// SPDX-License-Identifier: GPL-3.0-or-later
//! Portable Unix sparse-file mirror for immutable, indexed byte ranges.
//! The caller owns source identity, admission policy and background scheduling.
use std::{fs::{File, OpenOptions}, io::{self, Read, Seek, SeekFrom, Write}, os::unix::fs::FileExt, path::Path, sync::{Mutex, RwLock}};
const MAGIC: &[u8;8] = b"BMIR0001";
#[derive(Clone, Copy, Debug)]
pub struct Range { pub offset: u64, pub len: u32 }
struct State { slots: Vec<Option<u32>>, used: u64 }
struct Writer { journal: File, failed: bool }
pub struct Mirror {
    data: File, ranges: Vec<Range>, cap: u64,
    state: RwLock<State>, writer: Mutex<Writer>,
}
fn invalid() -> io::Error { io::Error::new(io::ErrorKind::InvalidData, "invalid mirror metadata") }
const fn crc_table() -> [u32;256] {
    let mut table=[0;256]; let mut i=0;
    while i<256 { let mut v=i as u32; let mut k=0;
        while k<8 {v=(v>>1)^(0xedb88320 & 0u32.wrapping_sub(v&1));k+=1}
        table[i]=v;i+=1;
    } table
}
static CRC_TABLE:[u32;256]=crc_table();
fn crc(b:&[u8])->u32 {
    let mut c=!0u32;
    for &v in b {c=CRC_TABLE[((c^v as u32)&255) as usize]^(c>>8)}
    !c
}
pub mod reader;
pub mod policy;
pub mod transport;
fn header(identity: [u8;32], size: u64, ranges: &[Range]) -> Vec<u8> {
    let mut h = Vec::new();
    h.extend(MAGIC); h.extend(identity); h.extend(size.to_le_bytes()); h.extend((ranges.len() as u64).to_le_bytes());
    // Bind metadata to the exact layout as well as the caller's source identity.
    for r in ranges { h.extend(r.offset.to_le_bytes()); h.extend(r.len.to_le_bytes()); }
    h
}
impl Mirror {
    /// Use a dedicated, application-owned directory on a sparse-capable filesystem.
    /// identity must identify the immutable source contents and index, not just its name.
    pub fn open(dir: &Path, identity: [u8;32], size: u64, ranges: Vec<Range>, cap: u64) -> io::Result<Self> {
        if ranges.len() > u32::MAX as usize { return Err(invalid()); }
        let mut end = 0;
        for r in &ranges {
            if r.len == 0 || r.offset < end { return Err(invalid()); }
            end = r.offset.checked_add(r.len as u64).filter(|v| *v <= size).ok_or_else(invalid)?;
        }
        let h = header(identity, size, &ranges);
        std::fs::create_dir_all(dir)?;
        let dp=dir.join("mirror.data"); let jp=dir.join("mirror.map");
        let (data,mut journal) = match (dp.exists(),jp.exists()) {
            (false,false) => {
                let d=OpenOptions::new().read(true).write(true).create_new(true).open(dp)?;
                d.set_len(size)?; d.sync_all()?;
                let mut j=OpenOptions::new().read(true).append(true).create_new(true).open(jp)?;
                j.write_all(&h)?; j.sync_all()?; File::open(dir)?.sync_all()?;
                (d,j)
            },
            (true,true) => (OpenOptions::new().read(true).write(true).open(dp)?,OpenOptions::new().read(true).append(true).open(jp)?),
            _=>return Err(invalid()),
        };
        if data.metadata()?.len()!=size { return Err(invalid()); }
        // A newly created journal was just written; rewind before replay.
        journal.seek(SeekFrom::Start(0))?;
        let mut got=vec![0;h.len()]; journal.read_exact(&mut got)?;
        if got!=h { return Err(invalid()); }
        let mut slots=vec![None;ranges.len()]; let mut used=0u64; let mut valid=h.len() as u64;
        loop {
            let mut rec=[0u8;12]; let mut n=0;
            while n<rec.len() { let k=journal.read(&mut rec[n..])?; if k==0 {break} n+=k; }
            if n==0 {break}
            if n!=12 || crc(&rec[..8])!=u32::from_le_bytes(rec[8..12].try_into().unwrap()) {
                // Incomplete/torn last record is not published.
                if journal.metadata()?.len()>valid+n as u64 {return Err(invalid())}
                journal.set_len(valid)?; journal.sync_all()?; break
            }
            let id=u32::from_le_bytes(rec[..4].try_into().unwrap()) as usize;
            let sum=u32::from_le_bytes(rec[4..8].try_into().unwrap());
            let slot=slots.get_mut(id).ok_or_else(invalid)?;
            if slot.is_some() {return Err(invalid())}
            *slot=Some(sum); used+=ranges[id].len as u64; valid+=12;
        }
        Ok(Self{data,ranges,cap:cap.min(size),state:RwLock::new(State{slots,used}),writer:Mutex::new(Writer{journal,failed:false})})
    }
    pub fn used(&self)->u64 {self.state.read().unwrap().used}
    /// Missing, corrupt or unreadable cache bytes are a miss, never source data.
    pub fn read_local(&self,id:usize,out:&mut[u8])->bool {
        let Some(r)=self.ranges.get(id) else{return false};
        if out.len()!=r.len as usize{return false}
        let Some(sum)=self.state.read().unwrap().slots[id] else{return false};
        self.data.read_exact_at(out,r.offset).is_ok() && crc(out)==sum
    }
    /// Call from a background worker with data already received from the source.
    /// A batch is published only after both data and its journal have been synced.
    /// Capacity is payload bytes, not filesystem allocation or metadata.
    pub fn store_batch(&self,items:&[(usize,&[u8])])->io::Result<u64> {
        let mut w=self.writer.lock().unwrap();
        if w.failed{return Err(invalid())}
        let mut pending=Vec::new(); let mut records=Vec::new(); let mut added=0u64;
        {
            let s=self.state.read().unwrap();
            for &(id,b) in items {
                let r=self.ranges.get(id).ok_or_else(invalid)?;
                if b.len()!=r.len as usize{return Err(invalid())}
                if s.slots[id].is_some()||pending.iter().any(|(i,_,_)|*i==id){continue}
                if s.used.saturating_add(added).saturating_add(r.len as u64)>self.cap{continue}
                pending.push((id,b,crc(b)));added+=r.len as u64;
            }
        }
        if pending.is_empty(){return Ok(0)}
        for &(id,b,sum) in &pending {
            if let Err(e)=self.data.write_all_at(b,self.ranges[id].offset){w.failed=true;return Err(e)}
            let mut rec=[0u8;12];rec[..4].copy_from_slice(&(id as u32).to_le_bytes());
            rec[4..8].copy_from_slice(&sum.to_le_bytes());let check=crc(&rec[..8]);
            rec[8..].copy_from_slice(&check.to_le_bytes());records.extend(rec);
        }
        if let Err(e)=self.data.sync_data().and_then(|_|w.journal.write_all(&records)).and_then(|_|w.journal.sync_data()){w.failed=true;return Err(e)}
        let mut s=self.state.write().unwrap();
        for (id,_,sum) in pending{s.slots[id]=Some(sum)}
        s.used+=added;Ok(added)
    }
}
#[cfg(test)]
mod tests {
 use super::*;
 #[test] fn persistence_capacity_and_corruption(){
    let d=std::env::temp_dir().join(format!("mirror-core-{}-{:?}",std::process::id(),std::thread::current().id()));
    let _=std::fs::remove_dir_all(&d);
    let r=vec![Range{offset:64,len:4},Range{offset:8192,len:4},Range{offset:16384,len:4}];
    let m=Mirror::open(&d,[7;32],32768,r.clone(),8).unwrap();
    let mut out=[0;4];assert!(!m.read_local(0,&mut out));
    assert_eq!(m.store_batch(&[(0,b"abcd"),(0,b"abcd"),(2,b"wxyz"),(1,b"efgh")]).unwrap(),8);
    assert_eq!(m.used(),8);assert!(m.read_local(2,&mut out));assert_eq!(&out,b"wxyz");assert!(!m.read_local(1,&mut out));drop(m);
    let m=Mirror::open(&d,[7;32],32768,r.clone(),8).unwrap();
    assert!(m.read_local(0,&mut out));assert_eq!(&out,b"abcd");
    m.data.write_all_at(b"bad!",64).unwrap();assert!(!m.read_local(0,&mut out));drop(m);
    assert!(Mirror::open(&d,[8;32],32768,r,8).is_err());std::fs::remove_dir_all(d).unwrap();
 }
}
