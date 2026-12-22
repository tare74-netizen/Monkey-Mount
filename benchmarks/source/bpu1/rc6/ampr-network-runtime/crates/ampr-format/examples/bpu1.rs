//! BPU1 host experiment. Read-only, one immutable Forge archive per reader.
//! Application-level driver, independent of the USB transport and decoder.
use ampr_format::zstd::{self, Index, ChunkRecord};
use std::{
    fs::{self,File}, io::{self,Error,ErrorKind}, os::unix::fs::FileExt, path::Path,
    sync::atomic::{AtomicUsize,Ordering}, thread, time::Instant,
};
const WINDOW: usize = 2*1024*1024;
fn bad(s:&str)->Error {Error::new(ErrorKind::InvalidData,s.to_owned())}
fn checked<T>(v:ampr_format::Result<T>)->io::Result<T>{
    v.map_err(|e|bad(&format!("Forge: {e:?}")))
}

// Logical request only. The caller cannot supply a PAK path or byte offset.
#[repr(C)]
#[derive(Clone,Copy,Debug)]
struct Read { first:u32, count:u32 }
const _: [();8]=[();std::mem::size_of::<Read>()];
#[derive(Debug,PartialEq)]
struct Done { chunks:u32, bytes:usize, reads:u32 }
struct Reader { table:Vec<ChunkRecord>, files:Vec<File> }
impl Reader {
    fn open(root:&Path)->io::Result<Self>{
        let bytes=fs::read(root.join("ampr_zstd.index"))?;
        let idx=checked(Index::open(&bytes[..]))?;
        let mut files=Vec::new();
        for id in 0..idx.volume_count(){
            let mut buf=[0;48];
            let name=checked(zstd::volume_name(id,&mut buf))?;
            let path=root.join(name);
            if !fs::symlink_metadata(&path)?.is_file(){return Err(bad("expected regular PAK"))}
            let f=File::open(path)?;
            if f.metadata()?.len()!=checked(idx.volume_size(id))? {return Err(bad("volume size"))}
            let mut h=[0;64];
            f.read_exact_at(&mut h,0)?;
            checked(zstd::volume_header(&h,&idx,id))?;
            files.push(f);
        }
        let mut table=Vec::with_capacity(idx.chunk_count() as usize);
        for id in 0..idx.chunk_count(){
            let c=checked(idx.chunk(id))?;
            if c.offset<64 || c.stored_size==0 ||
                u64::from(c.offset)+u64::from(c.stored_size)>checked(idx.volume_size(c.volume_id.into()))? {
                return Err(bad("chunk outside payload"))
            }
            table.push(c);
        }
        Ok(Self{table,files})
    }
    // A caller owns dst exclusively until completion. On error discard the entire buffer.
    fn read(&self,q:Read,dst:&mut [u8],merge:bool)->io::Result<Done>{
        let end=q.first.checked_add(q.count).ok_or_else(||bad("overflow"))?;
        let rows=self.table.get(q.first as usize..end as usize).ok_or_else(||bad("range"))?;
        if rows.is_empty(){return Err(bad("empty request"))}
        let mut bytes=0usize;
        for c in rows {
            bytes=bytes.checked_add(c.stored_size as usize).ok_or_else(||bad("length"))?;
            if bytes>dst.len() || bytes>WINDOW {return Err(bad("window capacity"))}
        }
        let (mut i,mut pos,mut reads)=(0,0,0);
        while i<rows.len(){
            let c=rows[i];
            let mut len=c.stored_size as usize;
            i+=1;
            while merge && i<rows.len() && rows[i].volume_id==c.volume_id &&
                u64::from(rows[i].offset)==u64::from(c.offset)+len as u64 {
                len+=rows[i].stored_size as usize;
                i+=1;
            }
            let file=self.files.get(c.volume_id as usize).ok_or_else(||bad("volume"))?;
            file.read_exact_at(&mut dst[pos..pos+len],c.offset.into())?;
            pos+=len;
            reads+=1;
        }
        Ok(Done{chunks:q.count,bytes,reads})
    }
}

fn bench(reader:&Reader,jobs:&[Read],workers:usize,merge:bool)->io::Result<()>{
    let next=AtomicUsize::new(0);
    let mut buffers:Vec<_>=(0..workers).map(|_|vec![0u8;WINDOW]).collect();
    let start=Instant::now();
    let mut timings=Vec::with_capacity(jobs.len());
    let (mut total,mut calls)=(0u64,0u64);
    thread::scope(|s| -> io::Result<()>{
        let mut threads=Vec::new();
        for dst in &mut buffers {
            threads.push(s.spawn(|| -> io::Result<_> {
                let mut times=Vec::with_capacity(jobs.len()/workers+1);
                let (mut bytes,mut reads)=(0u64,0u64);
                while let Some(&job)=jobs.get(next.fetch_add(1,Ordering::Relaxed)){
                    let t=Instant::now();
                    let d=reader.read(job,dst,merge)?;
                    times.push(t.elapsed().as_micros());
                    bytes+=d.bytes as u64;
                    reads+=u64::from(d.reads);
                }
                Ok((bytes,reads,times))
            }));
        }
        for handle in threads {
            let (bytes,reads,times)=handle.join().map_err(|_|bad("worker panic"))??;
            total+=bytes; calls+=reads; timings.extend(times);
        }
        Ok(())
    })?;
    let elapsed=start.elapsed().as_secs_f64();
    timings.sort_unstable();
    println!("merge={merge} workers={workers} bytes={total} ranges={calls} MB/s={:.2} p95_us={}",
        total as f64/1e6/elapsed,timings[(timings.len()*95).div_ceil(100)-1]);
    Ok(())
}
#[allow(dead_code)]
fn main()->io::Result<()>{
    let root=std::env::args_os().nth(1).ok_or_else(||bad("pass archive directory"))?;
    benchmark(Path::new(&root))
}

pub fn benchmark(root:&Path)->io::Result<()>{
    let reader=Reader::open(root)?;
    let n=reader.table.len().min(16384) as u32;
    if n==0 {return Err(bad("no chunks"))}
    println!("volumes={} chunks={} sample={n}",reader.files.len(),reader.table.len());
    let mut jobs:Vec<_>=(0..n).step_by(8).map(|first|Read{first,count:(n-first).min(8)}).collect();
    // Check both paths against each other on a bounded sample before timing.
    let mut a=vec![0;WINDOW];
    let mut b=vec![0;WINDOW];
    for &job in jobs.iter().step_by(jobs.len().div_ceil(32)) {
        let x=reader.read(job,&mut a,false)?;
        let y=reader.read(job,&mut b,true)?;
        if x.bytes!=y.bytes || a[..x.bytes]!=b[..y.bytes] {return Err(bad("read mismatch"))}
    }
    println!("Sample byte comparison passed");
    for random in [false,true] {
        if random {
            let mut seed=1234567u32;
            for i in (1..jobs.len()).rev(){
                seed=seed.wrapping_mul(1664525).wrapping_add(1013904223);
                jobs.swap(i,seed as usize%(i+1));
            }
        }
        println!("shuffled_windows={random} OS cache enabled");
        for (round,order) in [[false,true],[true,false]].into_iter().enumerate() {
            println!("round={}",round+1);
            for workers in [1,2,4,8] {
                for merge in order {bench(&reader,&jobs,workers,merge)?}
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use ampr_format::{crc32,zstd::{path_hash,CHUNK_SIZE,CHUNK_SHIFT,VOLUME_HEADER_SIZE,INDEX_HEADER_SIZE,INDEX_MAGIC}};
    use std::path::PathBuf;
    static SEQ:AtomicUsize=AtomicUsize::new(0);
    struct Temp(PathBuf);
    impl Temp {
        fn new()->Self{
            let path=std::env::temp_dir().join(format!("bpu1-{}-{}",std::process::id(),SEQ.fetch_add(1,Ordering::Relaxed)));
            fs::create_dir(&path).unwrap();
            Self(path)
        }
    }
    impl Drop for Temp {fn drop(&mut self){let _=fs::remove_dir_all(&self.0);}}

    // Fixture from the existing ampr-format zstd tests.
    fn record(offset: u32, stored_size: u32, codec: u64) -> u64 {
        u64::from(offset) | (u64::from(stored_size - 1) << 44) | (codec << 62)
    }

    /// One file of a full raw chunk plus a 10-byte tail stored as 9 zstd bytes.
    fn image(shift: u8, tail_codec: u64) -> Vec<u8> {
        image_with(b"a.bin", shift, tail_codec)
    }

    fn image_with(path: &[u8], shift: u8, tail_codec: u64) -> Vec<u8> {
        let size = CHUNK_SIZE + 10;
        let first = VOLUME_HEADER_SIZE as u32;
        let records = [
            record(first, CHUNK_SIZE as u32, 0),
            record(first + CHUNK_SIZE as u32, 9, tail_codec),
        ];
        let mut out = std::vec![0u8; INDEX_HEADER_SIZE];
        out.extend_from_slice(&path_hash(path).to_le_bytes());
        out.extend_from_slice(&size.to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes()); // first_chunk
        out.extend_from_slice(&0u32.to_le_bytes()); // path_off
        out.extend_from_slice(&(path.len() as u16).to_le_bytes());
        out.extend_from_slice(&[0; 6]); // flags, reserved
        records
            .iter()
            .for_each(|r| out.extend_from_slice(&r.to_le_bytes()));
        let volume = VOLUME_HEADER_SIZE as u64 + CHUNK_SIZE + 9;
        out.extend_from_slice(&volume.to_le_bytes());
        out.extend_from_slice(path);
        let h = &mut out[..INDEX_HEADER_SIZE];
        h[..8].copy_from_slice(INDEX_MAGIC);
        h[8..12].copy_from_slice(&1u32.to_le_bytes());
        h[12..16].copy_from_slice(&(INDEX_HEADER_SIZE as u32).to_le_bytes());
        h[16] = shift;
        h[17] = 5;
        h[20..24].copy_from_slice(&1u32.to_le_bytes());
        h[24..40].copy_from_slice(&[7; 16]);
        for (at, value) in [
            (40, 1u64),
            (48, 2),
            (56, 128),
            (64, 160),
            (72, 176),
            (80, 184),
            (88, path.len() as u64),
            (96, size),
        ] {
            h[at..at + 8].copy_from_slice(&value.to_le_bytes());
        }
        // The header CRC covers the header with bytes 112..120 still zero.
        let header_crc = crc32(&out[..INDEX_HEADER_SIZE]);
        let payload_crc = crc32(&out[INDEX_HEADER_SIZE..]);
        out[112..116].copy_from_slice(&payload_crc.to_le_bytes());
        out[116..120].copy_from_slice(&header_crc.to_le_bytes());
        out
    }


    fn archive()->Temp{
        let dir=Temp::new();
        fs::write(dir.0.join("ampr_zstd.index"),image(CHUNK_SHIFT,1)).unwrap();
        let mut h=[0u8;64];
        h[..8].copy_from_slice(b"AMPRZDT1");
        h[8..12].copy_from_slice(&1u32.to_le_bytes());
        h[12..16].copy_from_slice(&64u32.to_le_bytes());
        h[20..24].copy_from_slice(&1u32.to_le_bytes());
        h[24..40].fill(7);
        h[40..48].copy_from_slice(&(CHUNK_SIZE+9).to_le_bytes());
        let crc=crc32(&h);
        h[60..].copy_from_slice(&crc.to_le_bytes());
        let mut data=h.to_vec();
        data.extend((0..CHUNK_SIZE).map(|i|(i%251) as u8));
        data.extend_from_slice(b"tailbytes");
        fs::write(dir.0.join("ampr_zstd-000.pak"),data).unwrap();
        dir
    }
    const BOTH:Read=Read{first:0,count:2};
    #[test]
    fn exact_bytes_and_one_read(){
        let d=archive();
        let r=Reader::open(&d.0).unwrap();
        let mut dst=vec![99;CHUNK_SIZE as usize+10];
        let mut plain=dst.clone();
        let got=r.read(BOTH,&mut dst,true).unwrap();
        assert_eq!(got,Done{chunks:2,bytes:CHUNK_SIZE as usize+9,reads:1});
        assert_eq!(r.read(BOTH,&mut plain,false).unwrap().reads,2);
        assert_eq!(plain,dst);
        assert_eq!(&dst[..got.bytes],&fs::read(d.0.join("ampr_zstd-000.pak")).unwrap()[64..]);
        assert_eq!(dst[got.bytes],99);
    }
    #[test]
    fn bad_requests_do_not_touch_destination(){
        let d=archive();
        let r=Reader::open(&d.0).unwrap();
        let mut dst=[77;8];
        for q in [Read{first:0,count:0},Read{first:2,count:1},Read{first:u32::MAX,count:2},Read{first:1,count:1}]{
            assert!(r.read(q,&mut dst,true).is_err());
            assert_eq!(dst,[77;8]);
        }
    }
    #[test]
    fn corrupt_index_is_rejected(){
        let d=archive();
        let mut idx=image(CHUNK_SHIFT,1);
        idx[128]^=1;
        fs::write(d.0.join("ampr_zstd.index"),idx).unwrap();
        assert!(Reader::open(&d.0).is_err());
    }
    #[test]
    fn invalid_volume_is_rejected(){
        let d=archive();
        let path=d.0.join("ampr_zstd-000.pak");
        let mut data=fs::read(&path).unwrap();
        data[24]^=1;
        let crc=crc32(&{let mut h=data[..64].to_vec();h[60..].fill(0);h});
        data[60..64].copy_from_slice(&crc.to_le_bytes());
        fs::write(path,data).unwrap();
        assert!(Reader::open(&d.0).is_err());
    }
    #[test]
    fn truncated_after_open_fails(){
        let d=archive();
        let r=Reader::open(&d.0).unwrap();
        File::options().write(true).open(d.0.join("ampr_zstd-000.pak")).unwrap().set_len(70).unwrap();
        assert_eq!(r.read(BOTH,&mut vec![0;WINDOW],true).unwrap_err().kind(),ErrorKind::UnexpectedEof);
    }
    #[test]
    fn volume_boundary_and_gap(){
        let d=Temp::new();
        let mut files=vec![];
        for (i,payload) in [b"abXXXXXX",b"XXcdXXef"].iter().enumerate(){
            let p=d.0.join(i.to_string());
            let mut data=vec![0;64];
            data.extend_from_slice(*payload);
            fs::write(&p,data).unwrap();
            files.push(File::open(p).unwrap());
        }
        let table=[(0,64),(1,66),(1,70)].map(|(volume_id,offset)|ChunkRecord{offset,volume_id,stored_size:2,codec:0}).to_vec();
        let r=Reader{files,table};
        let mut b=[0;6];
        assert_eq!(r.read(Read{first:0,count:3},&mut b,true).unwrap().reads,3);
        assert_eq!(&b,b"abcdef");
    }
    #[test]
    fn concurrent_reads_preserve_offsets(){
        let d=archive();
        let r=Reader::open(&d.0).unwrap();
        thread::scope(|s|{
            for _ in 0..8 {
                s.spawn(||{
                    let mut b=[0;9];
                    for _ in 0..128 {
                        r.read(Read{first:1,count:1},&mut b,true).unwrap();
                        assert_eq!(&b,b"tailbytes");
                    }
                });
            }
        });
    }
}
