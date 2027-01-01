//! Banana Network: only built into the separate network SPRX. Never returns
//! successful zero-filled data and only uses verified USB copies in Split. The ordinary AMPR
//! binaries are not modified. Runs in AMPR's existing pack worker, outside PACK_M.
mod conn;
mod dual_config;
pub(crate) mod free_adaptive;
mod vectored;
pub(crate) use super::telemetry;
pub(crate) mod usb_gate;
pub(crate) mod ssd_map;
#[cfg(all(not(test), target_os = "freebsd"))]
pub(crate) mod ssd;
use vectored::fill_vectored;
pub(crate) use dual_config::DualConfig;
pub(crate) use free_adaptive::UsbAdaptive;
use conn::Conn;
use ampr_format::{banana_wire::{self,request}, Error,Result};
use core::{ffi::c_int,sync::atomic::{AtomicU32,Ordering}};
use super::{sync::{Mutex,Once,SyncCell,spin_pause_or_yield},sys};
use super::pack::SceKernelIovec;
const MAX_ROOT:usize=4000;
struct Config { ip:[u8;4],port:u16,timeout:u8,flags:u8,workers:usize,root_len:usize,root:[u8;MAX_ROOT] }
static INIT:Once=Once::new();
static CONFIG:SyncCell<Option<Config>>=SyncCell::new(None);
// Each slot owns one persistent connection. No lock is held across an unrelated
// slot's I/O. Header verification repeats after each reconnection.
struct Slot { lock:Mutex, state:SyncCell<SlotState> }
struct SlotState { conn:Option<Conn>, id:u32, verified:[u64;64] }
impl Slot { const fn new()->Self{Self{lock:Mutex::new(),state:SyncCell::new(SlotState{conn:None,id:0,verified:[0;64]})}} }
static SLOTS:[Slot;8]=[const{Slot::new()};8];
static LOG_M:Mutex=Mutex::new();
static LOG_LINES:AtomicU32=AtomicU32::new(0);
fn read_exact_at(fd:c_int, mut out:&mut[u8], mut offset:u64)->Result<()> {
    while !out.is_empty(){let n=unsafe{sys::real_physical_pread(fd,out.as_mut_ptr().cast(),out.len(),offset as i64)};
        if n>0 && n as usize<=out.len(){offset+=n as u64;out=&mut out[n as usize..];}
        else if n<0 && sys::errno()==4{continue}else{return Err(Error::Io)}
    }Ok(())
}
#[inline(never)]
fn config()->Result<&'static Config>{
    INIT.call_once(||{
        let fd=unsafe{sys::real_posix_open(c"/app0/banana-network.bin".as_ptr(),0,0)};
        if fd<0{return}
        let mut h=[0u8;20];
        let r=(||{read_exact_at(fd,&mut h,0)?;if &h[..8]!=b"BNET0001"{return Err(Error::Invalid)}
            let ip=[h[8],h[9],h[10],h[11]];
            if !(ip[0]==10 || ip[0]==172&&(16..=31).contains(&ip[1]) || ip[0]==192&&ip[1]==168 || ip[0]==169&&ip[1]==254){return Err(Error::Invalid)}
            let port=u16::from_be_bytes([h[12],h[13]]);let timeout=h[14];let flags=h[15];let workers=h[16] as usize;
            let root_len=u16::from_be_bytes([h[18],h[19]]) as usize;
            if port==0||!(1..=60).contains(&timeout)||!(1..=8).contains(&workers)||root_len>MAX_ROOT||h[17]!=0{return Err(Error::Invalid)}
            let mut cfg=Config{ip,port,timeout,flags,workers,root_len,root:[0;MAX_ROOT]};
            read_exact_at(fd,&mut cfg.root[..root_len],20)?;
            if root_len!=0&&!banana_wire::valid_path(&cfg.root[..root_len]){return Err(Error::Invalid)}
            Ok(cfg)
        })();
        unsafe{sys::real_physical_close(fd);if let Ok(c)=r{*CONFIG.get()=Some(c)}}
    });
    unsafe{(&*CONFIG.get()).as_ref().ok_or(Error::Invalid)}
}
#[inline(never)]
fn log(cfg:&Config, line:&[u8]) { log_inner(cfg,line,false); }
#[inline(never)]
fn log_inner(cfg:&Config, line:&[u8], diagnostic:bool) {
    // Logging and verbose debug are independent; only enabled logging writes
    // to the game cache. Debug gives per-window records; no output when off.
    if cfg.flags&3==0&&!diagnostic{return}
    let _g=LOG_M.lock();
    if cfg.flags&1!=0 { let _=unsafe{super::index::write_all(1,line)}; }
    if cfg.flags&2==0&&!diagnostic {return}
    // Rotate at session start and every 4096 records. Keep recent failures
    // instead of permanently disabling logging once verbose reads fill it.
    let count=LOG_LINES.fetch_add(1,Ordering::Relaxed);
    if count%4096==0 {unsafe{let _=sys::real_posix_rename(c"/app0/banana-runtime.log".as_ptr(),c"/app0/banana-runtime.previous.log".as_ptr());}}
    let fd=unsafe{sys::real_posix_open(c"/app0/banana-runtime.log".as_ptr(),0x209,0o644)}; // WRONLY|APPEND|CREAT
    if fd<0{return}
    let _=unsafe{super::index::write_all(fd,line)};
    unsafe{sys::real_physical_close(fd);}
}
struct LogLine { buf:[u8;192], len:usize }
impl core::fmt::Write for LogLine {
    fn write_str(&mut self, s:&str)->core::fmt::Result {
        if s.len()>self.buf.len()-self.len {return Err(core::fmt::Error)}
        self.buf[self.len..self.len+s.len()].copy_from_slice(s.as_bytes());self.len+=s.len();Ok(())
    }
}
#[inline(never)]
fn logf(cfg:&Config, args:core::fmt::Arguments<'_>){
    if cfg.flags&3==0{return}
    use core::fmt::Write;
    let mut line=LogLine{buf:[0;192],len:0};let _=line.write_fmt(args);log(cfg,&line.buf[..line.len]);
}
#[inline(never)]
fn read_slot_with(s:&mut SlotState,cfg:&Config,path:&[u8],volume:u32,offset:u64,len:usize,index:&super::pack::zstd::ZstdIndex,
    mut receive:impl FnMut(&mut Conn)->Result<()>)->Result<()> {
    let expected=index.volume_size(volume)?;
    if offset.checked_add(len as u64).is_none_or(|end|end>expected){return Err(Error::OutOfRange)}
    let attempts=if cfg.flags&4!=0{2}else{1};
    for attempt in 0..attempts {
        let r=(||{
            if s.conn.is_none(){s.conn=Some(Conn::open(cfg.ip,cfg.port,cfg.timeout)?);s.verified.fill(0);log(cfg,b"BNET connected AMPR 0.5.2 Network\n");}
            let c=s.conn.as_mut().ok_or(Error::Io)?;
            let i=(volume/64)as usize;let bit=1u64<<(volume%64);
            let seen=s.verified.get_mut(i).ok_or(Error::OutOfRange)?;
            if *seen&bit==0 {
                let mut header=[0u8;64];c.reset()?;s.id=s.id.wrapping_add(1);
                if request(c,s.id,3,path,0,&mut header)?!=expected{return Err(Error::Invalid)}
                ampr_format::zstd::volume_header(&header,index,volume)?;*seen|=bit;
            }
            c.reset()?;s.id=s.id.wrapping_add(1);
            banana_wire::request_into(c,s.id,3,path,offset,len,Some(expected),|c|receive(c))?;
            if cfg.flags&1!=0{logf(cfg,format_args!("BNET OK volume={} offset={} bytes={}\n",volume,offset,len));}Ok(())
        })();
        if r.is_ok(){return r}
        logf(cfg,format_args!("BNET FAIL volume={} offset={} bytes={} attempt={} error={:?} errno={}\n",volume,offset,len,attempt+1,r,sys::errno()));
        s.conn=None;s.verified.fill(0);
    }
    Err(Error::Io)
}
#[inline(never)]
fn read_zstd_with(volume:u16,offset:u64,len:usize,receive:impl FnMut(&mut Conn)->Result<()>)->Result<()> {
    let cfg=config()?;let index=super::pack::zstd::zstd_index().ok_or(Error::Invalid)?;
    let mut name=[0u8;32];let name=ampr_format::zstd::volume_name(u32::from(volume),&mut name)?.as_bytes();
    let mut path=[0u8;4096];let mut path_len=cfg.root_len;
    path[..path_len].copy_from_slice(&cfg.root[..path_len]);if path_len!=0{path[path_len]=b'/';path_len+=1;}
    path[path_len..path_len+name.len()].copy_from_slice(name);path_len+=name.len();
    let mut spins=0;loop{for slot in &SLOTS[..cfg.workers]{if let Some(_g)=slot.lock.try_lock(){
        return read_slot_with(unsafe{&mut *slot.state.get()},cfg,&path[..path_len],u32::from(volume),offset,len,index,receive)
    }}spin_pause_or_yield(&mut spins);}
}
#[inline(never)]
pub(crate) fn read_zstd(volume:u16,offset:u64,out:&mut[u8])->Result<()> {
    let len=out.len();
    read_zstd_with(volume,offset,len,|c|banana_wire::Transport::read_exact(c,out))
}
/// Disjoint, exclusive pipeline buffers supplied by the owning FREE reader.
/// One ordinary BNP2 READ; scatter the response without an extra allocation.
/// No completion is published until all windows have been filled.
#[cfg(all(not(test),target_os="freebsd"))]
pub(crate) unsafe fn read_lan_vectored(volume:u16,offset:u64,iov:&[SceKernelIovec])->Result<()>{
    let len=iov.iter().try_fold(0usize,|sum,v|{
        if v.iov_base.is_null() || v.iov_len==0{return None;}
        sum.checked_add(v.iov_len)
    }).ok_or(Error::Invalid)?;
    if len==0 || len>banana_wire::MAX_READ{return Err(Error::Invalid);}
    read_zstd_with(volume,offset,len,|c|{
        for v in iov {
            let bytes=unsafe{core::slice::from_raw_parts_mut(v.iov_base.cast::<u8>(),v.iov_len)};
            banana_wire::Transport::read_exact(c,bytes)?;
        }
        Ok(())
    })
}



pub(crate) fn split_enabled() -> bool {
    config().is_ok_and(|cfg| cfg.flags & 0x40 != 0)
}


fn usb_diag(stage:u8, volume:Option<u16>, offset:Option<u64>, errno:Option<i32>) {
    telemetry::usb_diagnostic(stage,volume,offset,errno,None);
}
fn usb_read_exact_at(fd:c_int, mut out:&mut[u8], mut offset:u64,
    stage:u8, volume:Option<u16>, requested:Option<u64>)->Result<()> {
    while !out.is_empty() {
        let n=unsafe{sys::real_physical_pread(fd,out.as_mut_ptr().cast(),out.len(),offset as i64)};
        if n>0 && n as usize<=out.len() {
            offset+=n as u64;out=&mut out[n as usize..];
        } else {
            let errno=(n<0).then(sys::errno);
            if errno==Some(4) {continue}
            usb_diag(stage,volume,requested,errno);
            return Err(Error::Io)
        }
    }
    Ok(())
}

// This is a physical USB source locator, not a second archive map.
// The shared ZSTD index supplies all volume sizes, offsets and chunk lengths.
// BUSB0001 has no per-file metadata. BREP0001 is read for existing mounts
// only; its legacy rows are deliberately never read or compared.
const REPLICA_ROOT_BYTES:usize=1024;
const USB_LOCATOR_BYTES:u64=32+2+REPLICA_ROOT_BYTES as u64;
struct ReplicaPlan { root:[u8;REPLICA_ROOT_BYTES], root_len:usize, volumes:u32 }
static PLAN_INIT:[Once;2]=[const{Once::new()};2];
static PLAN:[SyncCell<Option<ReplicaPlan>>;2]=[const{SyncCell::new(None)};2];
static LOCAL_FAILED:AtomicU32=AtomicU32::new(0);
struct LocalState {fd:c_int,volume:u16}
impl LocalState {
    const fn new()->Self{Self{fd:-1,volume:u16::MAX}}
    fn close(&mut self){
        if self.fd>=0 {
            unsafe{sys::real_physical_close(self.fd);}
            super::fd_cache::ampr_index_fd_pack_note_close();
        }
        *self=Self::new();
    }
}
struct LocalSlot {lock:Mutex,state:SyncCell<LocalState>,key:AtomicU32}
impl LocalSlot {
    const fn new()->Self{Self{lock:Mutex::new(),state:SyncCell::new(LocalState::new()),key:AtomicU32::new(0)}}
}
// Existing pack workers are the only callers. These are reusable read-only
// descriptors, not extra worker threads or data buffers.
static LOCAL_SLOTS:[LocalSlot;8]=[const{LocalSlot::new()};8];
fn regular_file_size(fd:c_int,stage:u8,volume:Option<u16>,offset:Option<u64>)->Result<u64>{
    let mut st=super::index::Stat::default();
    if unsafe{sys::real_physical_fstat(fd,(&mut st as *mut super::index::Stat).cast())}!=0 {
        usb_diag(stage,volume,offset,Some(sys::errno()));return Err(Error::Io)
    }
    if !st.is_reg()||st.st_size<0 {usb_diag(stage,volume,offset,None);return Err(Error::Io)}
    Ok(st.st_size as u64)
}
fn decode_usb_locator(h:&[u8;32],rec:&[u8;2+REPLICA_ROOT_BYTES],size:u64,
    archive:&[u8;16],expected_volumes:u32)->core::result::Result<ReplicaPlan,u8>{
    let legacy=&h[..8]==b"BREP0001";
    if (!legacy && &h[..8]!=b"BUSB0001")||h[14..16]!=[0;2]||h[16..32]!=archive[..] {
        return Err(telemetry::USB_PLAN_IDENTITY)
    }
    let volumes=u32::from_le_bytes(h[8..12].try_into().unwrap());
    if volumes==0||volumes>4096||volumes!=expected_volumes||h[12..14]!=[1,0] {
        return Err(telemetry::USB_PLAN_GEOMETRY)
    }
    let expected_size=USB_LOCATOR_BYTES+if legacy {u64::from(volumes)*56}else{0};
    if size!=expected_size {return Err(telemetry::USB_PLAN_SIZE)}
    let n=u16::from_le_bytes([rec[0],rec[1]])as usize;
    if n==0||n>960{return Err(telemetry::USB_ROOT)}
    let r=&rec[2..2+n];
    if r.len()<9 || !r.starts_with(b"/mnt/usb") || !(b'0'..=b'7').contains(&r[8]) || (r.len()>9 && r[9]!=b'/')||r.contains(&0)||core::str::from_utf8(r).is_err()
        ||r[1..].split(|&c|c==b'/').any(|p|p.is_empty()||p==b"."||p==b"..")||rec[2+n..].iter().any(|&v|v!=0) {
        return Err(telemetry::USB_ROOT)
    }
    let mut root=[0u8;REPLICA_ROOT_BYTES];
    root[..n].copy_from_slice(r);
    Ok(ReplicaPlan{root,root_len:n,volumes})
}
fn local_plan_for(source:usize,index:&super::pack::zstd::ZstdIndex)->Option<&'static ReplicaPlan>{
    let init=PLAN_INIT.get(source)?;
    let plan=&PLAN[source];
    let path=if source==0 {c"/app0/banana-replicas.bin"} else {c"/app0/banana-replicas-2.bin"};
    init.call_once(||{
        let fd=unsafe{sys::real_posix_open(path.as_ptr(),0,0)};
        if fd<0{usb_diag(telemetry::USB_PLAN_OPEN,None,None,Some(sys::errno()));return}
        let parsed=(||->Result<ReplicaPlan>{
            let size=regular_file_size(fd,telemetry::USB_PLAN_SIZE,None,None)?;
            let mut h=[0u8;32];usb_read_exact_at(fd,&mut h,0,telemetry::USB_PLAN_READ,None,None)?;
            let mut rec=[0u8;2+REPLICA_ROOT_BYTES];usb_read_exact_at(fd,&mut rec,32,telemetry::USB_ROOT,None,None)?;
            decode_usb_locator(&h,&rec,size,index.archive_id(),index.volume_count())
                .map_err(|stage|{usb_diag(stage,None,None,None);Error::Invalid})
        })();
        // Keep only the validated source root in memory, not a plan fd.
        unsafe{sys::real_physical_close(fd);}
        if let Ok(p)=parsed {
            // Alias is validated by decode_usb_locator before indexing.
            if source==1 && local_plan_for(0,index).is_some_and(|first| first.root[8]==p.root[8]) {return;}
            unsafe{*plan.get()=Some(p)}
        }
    });
    unsafe{(&*plan.get()).as_ref()}
}
fn local_plan(index:&super::pack::zstd::ZstdIndex)->Option<&'static ReplicaPlan>{
    local_plan_for(0,index)
}
fn local_read(s:&mut LocalState,plan:&ReplicaPlan,volume:u16,offset:u64,len:u64,read:&mut dyn FnMut(c_int)->Result<()>,index:&super::pack::zstd::ZstdIndex)->Result<()> {
    let v=u32::from(volume);
    let (vol,at)=(Some(volume),Some(offset));
    if v>=plan.volumes{usb_diag(telemetry::USB_RANGE,vol,at,None);return Err(Error::OutOfRange)}
    let expected=index.volume_size(v).map_err(|e|{usb_diag(telemetry::USB_RANGE,vol,at,None);e})?;
    if offset.checked_add(len).is_none_or(|end|end>expected){usb_diag(telemetry::USB_RANGE,vol,at,None);return Err(Error::OutOfRange)}
    if s.fd<0||s.volume!=volume{
        s.close();
        let n=plan.root_len;
        let mut name=[0u8;32];let name=ampr_format::zstd::volume_name(v,&mut name).map_err(|e|{usb_diag(telemetry::USB_RANGE,vol,at,None);e})?.as_bytes();
        let mut path=[0u8;1024];path[..n].copy_from_slice(&plan.root[..n]);path[n]=b'/';path[n+1..n+1+name.len()].copy_from_slice(name);
        if !super::fd_cache::ampr_index_fd_cache_release_open_fd_budget_headroom(1){usb_diag(telemetry::USB_FD_BUDGET,vol,at,None);return Err(Error::Io)}
        let fd=unsafe{sys::real_posix_open(path.as_ptr().cast(),0,0)};
        if fd<0{usb_diag(telemetry::USB_VOLUME_OPEN,vol,at,Some(sys::errno()));return Err(Error::Io)}
        super::fd_cache::ampr_index_fd_pack_note_open();
        s.fd=fd;s.volume=volume;
        // Match the native local ZSTD reader: size and volume header against
        // the mounted index. No mount-time device/inode/timestamp identity
        // comparison. The same validated range is used for LAN and USB.
        if regular_file_size(fd,telemetry::USB_VOLUME_STAT,vol,at)?!=expected {
            usb_diag(telemetry::USB_VOLUME_STAT,vol,at,None);return Err(Error::Invalid)
        }
        let mut header=[0u8;64];usb_read_exact_at(fd,&mut header,0,telemetry::USB_HEADER_READ,vol,at)?;
        ampr_format::zstd::volume_header(&header,index,v).map_err(|e|{usb_diag(telemetry::USB_HEADER_INVALID,vol,at,None);e})?;
    }
    read(s.fd)
}

#[cfg(test)]
mod usb_locator_tests {
    use super::*;
    fn header(magic:&[u8;8])->[u8;32]{
        let mut h=[0u8;32];
        h[..8].copy_from_slice(magic);h[8..12].copy_from_slice(&2u32.to_le_bytes());
        h[12]=1;h[16..].copy_from_slice(&[42;16]);h
    }
    fn root(path:&[u8])->[u8;2+REPLICA_ROOT_BYTES]{
        let mut rec=[0u8;2+REPLICA_ROOT_BYTES];
        rec[..2].copy_from_slice(&(path.len()as u16).to_le_bytes());
        rec[2..2+path.len()].copy_from_slice(path);rec
    }
    #[test]
    fn usb_locator_no_per_file_identity_and_legacy_rows_not_read(){
        let rec=root(b"/mnt/usb0/test");
        let p=decode_usb_locator(&header(b"BUSB0001"),&rec,USB_LOCATOR_BYTES,&[42;16],2).ok().unwrap();
        assert_eq!(&p.root[..p.root_len],b"/mnt/usb0/test");
        assert_eq!(p.volumes,2);
        // No stamp bytes are passed to the parser, including for legacy input.
        let old=decode_usb_locator(&header(b"BREP0001"),&rec,USB_LOCATOR_BYTES+112,&[42;16],2).ok().unwrap();
        assert_eq!(&old.root[..old.root_len],&p.root[..p.root_len]);
    }
    #[test]
    fn usb_locator_rejects_wrong_archive_geometry_and_root(){
        let h=header(b"BUSB0001");let rec=root(b"/mnt/usb0/test");
        assert_eq!(decode_usb_locator(&h,&rec,USB_LOCATOR_BYTES,&[0;16],2).err(),Some(telemetry::USB_PLAN_IDENTITY));
        assert_eq!(decode_usb_locator(&h,&rec,USB_LOCATOR_BYTES,&[42;16],3).err(),Some(telemetry::USB_PLAN_GEOMETRY));
        assert_eq!(decode_usb_locator(&h,&rec,USB_LOCATOR_BYTES+1,&[42;16],2).err(),Some(telemetry::USB_PLAN_SIZE));
        for path in [b"/mnt/usb0/../test".as_slice(),b"/mnt/usb8/test",b"/mnt/usb0x/test",b"/data/test"] {
            assert_eq!(decode_usb_locator(&h,&root(path),USB_LOCATOR_BYTES,&[42;16],2).err(),Some(telemetry::USB_ROOT));
        }
    }
}

// Reuse existing pack workers and one descriptor per active USB read.
// No PACK_M lock or shared pread queue. A failed partial read is overwritten
// in full by the original reader before the window can become valid.
fn usb_read_source(source:usize,volume:u16,offset:u64,len:u64,read:&mut dyn FnMut(c_int)->Result<()>)->Result<()> {
    let slots=match source {0=>&LOCAL_SLOTS[..4],1=>&LOCAL_SLOTS[4..],_=>return Err(Error::Invalid)};
    let index=super::pack::zstd::zstd_index().ok_or_else(||{usb_diag(telemetry::USB_INDEX,Some(volume),Some(offset),None);Error::Invalid})?;
    let plan=local_plan_for(source,index).ok_or(Error::Invalid)?;
    let key=1+u32::from(volume);
    let mut spins=0;
    loop {
        if LOCAL_FAILED.load(Ordering::Acquire)!=0 {usb_diag(telemetry::USB_DISABLED,Some(volume),Some(offset),None);return Err(Error::Io)}
        for pass in 0..2 {
            for slot in slots {
                if pass==0 && slot.key.load(Ordering::Relaxed)!=key {continue}
                if let Some(_guard)=slot.lock.try_lock() {
                    let state=unsafe{&mut *slot.state.get()};
                    let result=local_read(state,plan,volume,offset,len,read,index);
                    if result.is_err() {
                        state.close();
                        slot.key.store(0,Ordering::Relaxed);
                    } else {
                        slot.key.store(key,Ordering::Relaxed);
                    }
                    return result
                }
            }
        }
        spin_pause_or_yield(&mut spins);
    }
}

fn usb_read_one(volume:u16,offset:u64,out:&mut[u8])->Result<()> {
    let len=out.len()as u64;
    usb_read_source(0,volume,offset,len,&mut |fd|usb_read_exact_at(fd,out,offset,telemetry::USB_PREAD,Some(volume),Some(offset)))
}

/// Contiguous windows as one physical request, scattered straight into their
/// own pipeline buffers: no staging buffer, no copy.
#[cfg(all(not(test), target_os = "freebsd"))]
pub(crate) fn read_usb_vectored_for_dual(volume:u16,offset:u64,iov:&mut[SceKernelIovec])->Result<()> {
    read_usb_vectored_source(0,volume,offset,iov)
}
#[cfg(all(not(test), target_os = "freebsd"))]
pub(crate) fn read_usb_vectored_source(source:usize,volume:u16,offset:u64,iov:&mut[SceKernelIovec])->Result<()> {
    if !usb_direct_healthy_for(source) {return Err(Error::Io);}
    type F=unsafe extern "C" fn(c_int,*const SceKernelIovec,c_int,i64)->isize;
    // Each LOCAL_SLOTS descriptor has its own lock. Foreground reads must
    // not serialize behind the filler or each other on a global I/O mutex.
    let len=iov.iter().map(|v|v.iov_len as u64).sum();
    usb_read_source(source,volume,offset,len,&mut |fd|{
        let preadv=unsafe{sys::kernel_slot::<F>(sys::hook::preadv).or_else(||sys::resolve_kernel::<F>(c"preadv"))};
        match preadv {
            Some(f)=>{
                let result=fill_vectored(iov,offset,|v,at|loop{
                    let n=unsafe{f(fd,v.as_ptr(),v.len()as c_int,at as i64)};
                    let errno=(n<0).then(sys::errno);
                    if errno==Some(4){continue}
                    if n<=0{usb_diag(telemetry::USB_PREADV,Some(volume),Some(at),errno);}
                    return n
                });
                if result.is_err(){usb_diag(telemetry::USB_PREADV,Some(volume),Some(offset),None);}
                result
            },
            // No preadv export: same bytes, one pread per window.
            None=>{
                let mut at=offset;
                for v in iov.iter() {
                    let out=unsafe{core::slice::from_raw_parts_mut(v.iov_base.cast::<u8>(),v.iov_len)};
                    usb_read_exact_at(fd,out,at,telemetry::USB_PREAD,Some(volume),Some(at))?;at+=v.iov_len as u64;
                }
                Ok(())
            }
        }
    })
}

pub(crate) static FREE_ACTUAL:AtomicU32=AtomicU32::new(0);
static DUAL_CONFIG_INIT:Once=Once::new();
static DUAL_CONFIG:SyncCell<Option<DualConfig>>=SyncCell::new(None);
pub(crate) fn dual_config()->DualConfig {
    DUAL_CONFIG_INIT.call_once(||{
        let mut c=DualConfig::defaults();
        let fd=unsafe{sys::real_posix_open(c"/app0/banana-dual.conf".as_ptr(),0,0)};
        if fd>=0 {
            let mut b=[0u8;2048];
            let n=unsafe{sys::real_physical_pread(fd,b.as_mut_ptr().cast(),b.len(),0)};
            unsafe{sys::real_physical_close(fd);}
            if n>0 && (n as usize)<b.len() { if let Some(p)=DualConfig::parse(&b[..n as usize]){c=p;} }
        }
        c.ssd=false; c.telemetry=0;
        unsafe{*DUAL_CONFIG.get()=Some(c)}
    });
    unsafe{(*DUAL_CONFIG.get()).unwrap_or_else(DualConfig::defaults)}
}

/// Written once per mount so the manager can show what the runtime really
/// uses. Independent of the meter; the file is created while staging.
pub(crate) fn dual_report_active(c:&DualConfig,usb_readers:u32,lan_readers:u32) {
    use core::fmt::Write;
    let mut line=LogLine{buf:[b' ';192],len:0};
    let u=&c.usb;
    if write!(&mut line,"A1 {} {} {} {} {} {} {} {} {} {} {} {} END",
        u8::from(c.free),usb_readers,lan_readers,u8::from(u.adaptive),u.initial_bytes,u.min_bytes,u.max_bytes,
        u.grow_ns/1_000_000,u.shrink_ns/1_000_000,u.fill_percent,u.seek_gap_bytes>>20,u8::from(c.meter)).is_err(){return}
    if write!(&mut line," Q1 {} {}",dual_config().window_goal(),FREE_ACTUAL.load(Ordering::Acquire)).is_err(){return}
    let fd=unsafe{sys::real_posix_open(c"/app0/banana-dual.active".as_ptr(),0x101,0)};
    if fd>=0{unsafe{let _=super::index::write_all(fd,&line.buf);sys::real_physical_close(fd);}}
}




mod dual_route;
static ROUTES:dual_route::Routes=dual_route::Routes::new();
use core::sync::atomic::AtomicU64;
static USB_IO:Mutex=Mutex::new();
static LAN_FAILED:AtomicU32=AtomicU32::new(0);
static USB_BYTES:AtomicU64=AtomicU64::new(0);
static LAN_BYTES:AtomicU64=AtomicU64::new(0);
static LONG:AtomicU64=AtomicU64::new(0);
static ERRORS:AtomicU64=AtomicU64::new(0);
static READS:AtomicU64=AtomicU64::new(0);
static MICROS:AtomicU64=AtomicU64::new(0);
static PEAK:AtomicU64=AtomicU64::new(0);
static LAST:AtomicU64=AtomicU64::new(0);
static REPORT:Mutex=Mutex::new();
static CACHE_HITS:AtomicU64=AtomicU64::new(0);
static CACHE_MISSES:AtomicU64=AtomicU64::new(0);
pub(crate) fn cache_lookup(hit: bool) {
    if !TELEMETRY.enabled.load(Ordering::Relaxed) { return; }
    let count = if hit { &CACHE_HITS } else { &CACHE_MISSES };
    count.fetch_add(1, Ordering::Relaxed);
}

/// The meter's API for DEEP LEARN: the same counters its page shows.
pub(crate) fn meter_snapshot()->[u64;7]{
    let o=Ordering::Relaxed;
    [USB_BYTES.load(o),LAN_BYTES.load(o),READS.load(o),MICROS.load(o),PEAK.load(o),LONG.load(o),ERRORS.load(o)]
}
pub(crate) fn sample(start:u64,local:bool,bytes:usize,ok:bool){
    use core::fmt::Write;
    let now=sys::monotonic_ns();
    let us=now.saturating_sub(start)/1000;
    let o=Ordering::Relaxed;
    if ok {
        let n=if local {&USB_BYTES}else{&LAN_BYTES};
        n.fetch_add(bytes as u64,o);
    }else{ERRORS.fetch_add(1,o);}
    READS.fetch_add(1,o);
    MICROS.fetch_add(us,o);
    PEAK.fetch_max(us,o);
    if us>20000{LONG.fetch_add(1,o);}
    let last=LAST.load(o);
    if last!=0 && now.saturating_sub(last)<1_000_000_000{return}
    let Some(_guard)=REPORT.try_lock() else{return};
    if LAST.compare_exchange(last,now,o,o).is_err(){return}
    let mut line=LogLine{buf:[b' ';192],len:0};
    if write!(&mut line,"D1 {} {} {} {} {} {} {} {} {} {} END",
        now/1_000_000,USB_BYTES.load(o),LAN_BYTES.load(o),READS.load(o),
        MICROS.load(o),PEAK.load(o),LONG.load(o),LOCAL_FAILED.load(o),ERRORS.load(o),LAN_FAILED.load(o)).is_err(){return}
    let (cache,index) = super::index_memory::allocated_cache_and_index();
    let end = line.len;
    if write!(&mut line," C1 {} {} {} {}",CACHE_HITS.load(o),CACHE_MISSES.load(o),cache,index).is_err(){
        line.buf[end..].fill(b' ');
    }
    // Fixed-size management file created while staging. Never create a source file.
    let fd=unsafe{sys::real_posix_open(c"/app0/banana-dual.stats".as_ptr(),0x101,0)};
    if fd>=0{unsafe{let _=super::index::write_all(fd,&line.buf);sys::real_physical_close(fd);}}
}
pub(crate) fn read_usb_locked_for_dual(volume: u16, offset: u64, out: &mut [u8]) -> Result<()> {
    let _io = USB_IO.lock();
    usb_read_one(volume, offset, out)
}

pub(crate) fn read_dual(volume:u16,offset:u64,out:&mut[u8])->Result<()> {
    // Inline recovery remains LAN-only; USBs claim the shared queue independently.
    read_zstd(volume,offset,out)
}

// Called only after the upstream pack and reactor workers have stopped.
pub(crate) fn shutdown(){
    for slot in &SLOTS{let _g=slot.lock.lock();let s=unsafe{&mut*slot.state.get()};s.conn=None;s.verified.fill(0);}
    for slot in &LOCAL_SLOTS{let _g=slot.lock.lock();unsafe{(&mut*slot.state.get()).close();}slot.key.store(0,Ordering::Relaxed);}
    // Both verified USB plans are released after all readers have stopped.
    for plan in &PLAN {
        unsafe { let _ = (&mut *plan.get()).take(); }
    }
}

#[allow(dead_code)]
const PLAN_EVERY_NS:u64=60_000_000_000;
pub(crate) static TELEMETRY:telemetry::Ring=telemetry::Ring::new();
// Base I/O counters are independent of Learning and of the display switch.
// Writers never wait; a racing sample is skipped instead of invented.
use ampr_format::control_wire::{IoAccumulator, IoCounters, IoRow, IoSnapshot, IO_SNAPSHOT_LEN};
use core::sync::atomic::AtomicBool;

static IO_DETAIL: AtomicBool = AtomicBool::new(false);

static IO_COUNTERS: [IoAccumulator; 3] = [const { IoAccumulator::new() }; 3];

#[cfg(all(not(test), target_os = "freebsd"))]
fn io_totals() -> [Option<IoCounters>; 3] {
    [IO_COUNTERS[0].snapshot(), IO_COUNTERS[1].snapshot(), IO_COUNTERS[2].snapshot()]
}

#[cfg(all(not(test), target_os = "freebsd"))]
fn publish_io_sample(bytes: &[u8; IO_SNAPSHOT_LEN]) {
    // Precreated when staging, not on the original source. Both copies
    // must match when read by Manager, which rejects a partial publication.
    let mut record = [0; IO_SNAPSHOT_LEN * 2];
    record[..IO_SNAPSHOT_LEN].copy_from_slice(bytes);
    record[IO_SNAPSHOT_LEN..].copy_from_slice(bytes);
    let fd = unsafe { sys::real_posix_open(c"/app0/banana-io.stats".as_ptr(), 0x101, 0) };
    if fd >= 0 {
        unsafe {
            let _ = super::index::write_all(fd, &record);
            sys::real_physical_close(fd);
        }
    }
}



/// Reader threads. One relaxed load when telemetry is off; never waits.
pub(crate) fn telemetry_record(volume:u16,offset:u64,bytes:usize,started:u64,source:u8,ok:bool){
    if !TELEMETRY.enabled.load(Ordering::Relaxed){return}
    telemetry_record_at(
        volume, offset, bytes, started, sys::monotonic_ns(),
        source, ok, 0, telemetry::DispatchTiming::UNKNOWN,
    );
}

/// Completion timestamps and IDs are shared by all windows in one USB read.
/// No allocation, network I/O or waiting here.
pub(crate) fn telemetry_record_at(
    volume: u16, offset: u64, bytes: usize,
    started: u64, finished: u64, source: u8, ok: bool,
    request_id: u64, dispatch: telemetry::DispatchTiming,
) {
    if !TELEMETRY.enabled.load(Ordering::Relaxed) {
        return;
    }
    let Some(counter) = source.checked_sub(1)
        .and_then(|i| IO_COUNTERS.get(usize::from(i)))
    else { return; };
    if started == 0 || finished < started {
        counter.invalidate();
        TELEMETRY.lose(1);
        return;
    }
    let elapsed_us = (finished / 1000).saturating_sub(started / 1000);
    counter.record(bytes as u64, elapsed_us, ok);
    if !IO_DETAIL.load(Ordering::Relaxed) {
        return;
    }
    let latency_us = u32::try_from(elapsed_us).unwrap_or(u32::MAX);
    TELEMETRY.push(telemetry::Event {
        start_us: started / 1000,
        end_us: finished / 1000,
        offset,
        length: bytes as u32,
        latency_us,
        volume,
        source,
        ok,
        request_id: if request_id == 0 {
            telemetry::next_request_id()
        } else {
            request_id
        },
        dispatch,
    });
}

/// Closes the idle local descriptors so the volume can be handed over.
pub(crate) fn usb_release(){
    let _io=USB_IO.lock();
    for slot in &LOCAL_SLOTS{
        let _guard=slot.lock.lock();
        unsafe{&mut *slot.state.get()}.close();
        slot.key.store(0,Ordering::Relaxed);
    }
}


#[cfg(all(not(test), target_os = "freebsd"))]
fn ssd_build_exchange<'a>(
    conn: &mut Conn,
    id: &mut u32,
    request: ampr_format::control_wire::BuildRequest,
    out: &'a mut [u8; ampr_format::control_wire::BUILD_REPLY_MAX],
) -> Result<Option<(ampr_format::control_wire::BuildReply<'a>, u64)>> {
    use ampr_format::control_wire as cw;

    let body = request.encode().ok_or(Error::Invalid)?;

    conn.reset()?;
    *id = (*id).wrapping_add(1);

    let sent = sys::monotonic_ns();

    match banana_wire::fetch(
        conn, *id, cw::OP_SSD_BUILD, &body, out,
    )? {
        Some(n) => {
            let reply = cw::decode_build_reply(
                out.get(..n).ok_or(Error::Invalid)?
            ).ok_or(Error::Invalid)?;

            Ok(Some((reply, sent)))
        }

        None => Ok(None),
    }
}

#[cfg(all(not(test), target_os = "freebsd"))]
fn cancel_ssd_build(
    build: &mut Option<crate::rt::ssd_copy::PreparedBuild>,
) {
    if let Some(b) = build.as_mut() {
        b.cancel();
    }

    ssd::control_cancel_copy();
}


#[cfg(all(not(test), target_os = "freebsd"))]
fn usb_diagnostic_log(cfg:&Config, d:&telemetry::UsbDiagnostic) {
    use core::fmt::Write;
    let mut line=LogLine{buf:[0;192],len:0};
    let _=write!(line,"USB DIAG {}: volume={:?} offset={:?} errno={:?} sample_us={:?}\n",
        telemetry::usb_stage_name(d.stage),d.volume,d.offset,d.errno,(d.sample_us!=0).then_some(d.sample_us));
    log_inner(cfg,&line.buf[..line.len],true);
    if let Some((expected,actual))=d.stamps {
        let fields=["size","dev","ino","mtime_sec","mtime_nsec","ctime_sec","ctime_nsec"];
        for i in 0..fields.len() {
            let mut line=LogLine{buf:[0;192],len:0};
            let _=write!(line,"USB DIAG stamp volume={:?} {} expected={} actual={}\n",
                d.volume,fields[i],expected[i],actual[i]);
            log_inner(cfg,&line.buf[..line.len],true);
        }
    }
}

// CONTROL's large wire buffers have a single owner and fixed storage.
// Moving them out of the worker stack keeps the 16 KiB guard-page budget.
// No DATA reader or other worker can access this scratch area.
#[cfg(all(not(test), target_os = "freebsd"))]
struct TelemetryScratch {
    events: [telemetry::Event; telemetry::BATCH],
    body: [u8; telemetry::BODY_MAX],
    build_reply: [u8; ampr_format::control_wire::BUILD_REPLY_MAX],
    inventory_rows: [u8; ampr_format::control_wire::INVENTORY_ROWS
        * ampr_format::control_wire::INVENTORY_RECORD],
}

#[cfg(all(not(test), target_os = "freebsd"))]
static TELEMETRY_SCRATCH_OWNER: Mutex = Mutex::new();

#[cfg(all(not(test), target_os = "freebsd"))]
static TELEMETRY_SCRATCH: SyncCell<TelemetryScratch> =
    SyncCell::new(TelemetryScratch {
        events: [telemetry::Event::EMPTY; telemetry::BATCH],
        body: [0; telemetry::BODY_MAX],
        build_reply: [0; ampr_format::control_wire::BUILD_REPLY_MAX],
        inventory_rows: [0; ampr_format::control_wire::INVENTORY_ROWS
            * ampr_format::control_wire::INVENTORY_RECORD],
    });

/// Dedicated CONTROL sender. DATA connections are unchanged.
#[cfg(all(not(test), target_os = "freebsd"))]
pub(crate) fn telemetry_run(
    stop: &dyn Fn() -> bool,
    pause_ms: &dyn Fn(u32),
    status: &dyn Fn() -> (u8, u8),
    _apply_mode: &dyn Fn(u8, u64) -> bool,
    _restore_mode: &dyn Fn(),
) {
    use ampr_format::control_wire as cw;
    const SYNC_NS:u64=1_000_000_000;
    let (Ok(cfg),Some(index))=(config(),super::pack::zstd::zstd_index())else{return;};
    let archive=*index.archive_id();
    let session=sys::monotonic_ns();
    if session==0{return;}
    let Some(_owner)=TELEMETRY_SCRATCH_OWNER.try_lock()else{return;};
    let body=unsafe{&mut (*TELEMETRY_SCRATCH.get()).body};
    let mut reply_body=[0u8;cw::REPLY_LEN];
    let mut cursor=cw::ClientCursor::default();
    let mut conn:Option<Conn>=None;
    let mut id=0u32;
    let meter=dual_config().meter;
    for counter in &IO_COUNTERS{counter.reset();}
    IO_DETAIL.store(false,Ordering::Release);
    TELEMETRY.enabled.store(meter,Ordering::Release);
    let mut next=0u64;
    let mut previous=(session/1000,io_totals());
    while !stop(){
        let now=sys::monotonic_ns();
        if now<next{pause_ms(100);continue;}
        next=now.saturating_add(SYNC_NS);
        let Some(sequence)=cursor.advance()else{break;};
        let (ack_id,ack_state)=cursor.ack();
        let (active_mode,usb_state)=status();
        let engine=super::pack::dual_readers::engine_status();
        let root=&cfg.root[..cfg.root_len];
        let report=cw::SyncRequest{
            archive,session,sequence,ack_id,ack_state,active_mode,usb_state,learning_mode:0,
            used_blocks:cw::UNKNOWN_U32,min_mib:cw::UNKNOWN_U32,target_mib:cw::UNKNOWN_U32,
            max_mib:cw::UNKNOWN_U32,free_bytes:cw::UNKNOWN_U64,build_done:0,build_total:0,root
        };
        let policy=cw::PolicySnapshot{
            ssd_enabled:false,update_during_game:false,automatic_mode:false,cache_writable:false,
            lan_source:cw::SOURCE_UNKNOWN,
            usb_source:if engine.present==0{cw::SOURCE_UNAVAILABLE}else{cw::SOURCE_UNKNOWN},
            lan_lanes:engine.requested.lan() as u8,usb_adaptive:cw::SETTING_UNKNOWN,
            min_mib:cw::UNKNOWN_U32,initial_mib:cw::UNKNOWN_U32,max_mib:cw::UNKNOWN_U32
        };
        let Some(n)=report.encode_with_multi(&policy,&engine,body)else{break;};
        // MIO3 identifies LAN / USB1 / USB2 explicitly. Never send USB2 bytes
        // in a legacy SSD telemetry frame, even to an incompatible server.
        let mut sample=None;
        if meter{
            let stamp=sys::monotonic_ns()/1000;
            let rows=io_totals();
            let (last,old)=previous;
            if let Some(span_us)=stamp.checked_sub(last){
                let mut measured=0u8;
                let mut samples=[IoRow::default();3];
                for i in 0..3{
                    if let (Some(a),Some(b))=(old[i],rows[i]){
                        if let Some(row)=IoRow::from_totals(a,b){measured|=1<<i;samples[i]=row;}
                    }
                }
                let snapshot=IoSnapshot{archive,session,sample_us:stamp,span_us,active_mode,usb_state,
                    measured,ssd_gate:0,rows:samples};
                if let Some(mut bytes)=snapshot.encode(){
                    bytes[..4].copy_from_slice(b"MIO3");
                    publish_io_sample(&bytes);
                    sample=Some(bytes);
                }
            }
            previous=(stamp,rows);
        }
        let result=(||->Result<()>{
            if conn.is_none(){conn=Some(Conn::open(cfg.ip,18775,2)?);}
            let c=conn.as_mut().ok_or(Error::Io)?;
            c.reset()?;
            id=id.wrapping_add(1);
            let sent_at=sys::monotonic_ns();
            let size=banana_wire::fetch(c,id,cw::OP_CONTROL_SYNC,&body[..n],&mut reply_body)?.ok_or(Error::Invalid)?;
            let reply=cw::decode_reply(&reply_body[..size]).ok_or(Error::Invalid)?;
            if !cursor.observe_with(session,&reply,|command,argument|{
                let now=sys::monotonic_ns();
                if command!=cw::CMD_MULTI_TUNING || stop() || sent_at==0 || now==0
                    || now>=sent_at.saturating_add(u64::from(reply.lease_ms)*1_000_000){return cw::ACK_REJECTED;}
                let Some(t)=cw::MultiTuning::decode(argument)else{return cw::ACK_REJECTED;};
                if super::pack::dual_readers::apply_multi_tuning(t){cw::ACK_DONE}else{cw::ACK_REJECTED}
            }){return Err(Error::Invalid);}
            if let Some(bytes)=sample{
                c.reset()?;id=id.wrapping_add(1);
                banana_wire::post(c,id,&bytes)?;
            }
            Ok(())
        })();
        if result.is_err(){conn=None;next=sys::monotonic_ns().saturating_add(SYNC_NS);}
    }
    TELEMETRY.enabled.store(false,Ordering::Release);
    IO_DETAIL.store(false,Ordering::Release);
}

pub(crate) mod reader_limits;

pub(crate) mod source_policy;
static SOURCE_POLICY: source_policy::SourcePolicy = source_policy::SourcePolicy::new();
static SOURCE_POLICY_INIT: Once = Once::new();

pub(crate) fn source_settings() -> source_policy::SourceSettings {
    SOURCE_POLICY_INIT.call_once(|| {
        let cfg = dual_config();
        let mut settings = source_policy::SourceSettings::from_legacy(
            cfg.ssd, false,
        );
        settings.usb[0].reader = cfg.usb_reader;
        settings.usb[0].lanes = cfg.usb_lanes as u8;
        let _ = SOURCE_POLICY.set(settings);
    });
    SOURCE_POLICY.get()
}

/// Caller serializes live admission changes under PACK_M.
/// An SSD cache cannot be created or staged by a live command.
#[cfg(all(not(test), target_os = "freebsd"))]
pub(crate) fn set_source_tuning(reader: bool, filler: bool, assist: bool, lanes:u8) -> bool {
    if filler || (assist && !dual_config().ssd) {
        return false;
    }
    let mut settings = source_settings();
    settings.usb[0].reader = reader;
    settings.usb[0].lanes = lanes;
    settings.usb[0].filler = false;
    settings.ssd_assist = assist;
    SOURCE_POLICY.set(settings)
}

pub(crate) fn ssd_assist_requested() -> bool {
    false
}

/// Only the idle Manager is authorized to write SSD cache additions.
/// Retain the old CONTROL path for safe refusal of legacy requests.
pub(crate) fn usb_filler_requested() -> bool { false }

#[cfg(all(not(test), target_os = "freebsd"))]
pub(crate) fn usb_source_present() -> bool {
    usb_source_mask()&1!=0
}
#[cfg(all(not(test), target_os = "freebsd"))]
pub(crate) fn usb_source_mask()->u32 {
    let Some(index)=super::pack::zstd::zstd_index()else{return 0;};
    u32::from(local_plan_for(0,index).is_some()) | (u32::from(local_plan_for(1,index).is_some())<<1)
}

static USB_DIRECT_FAILED: AtomicU32 = AtomicU32::new(0);
pub(crate) fn usb_direct_healthy() -> bool {
    usb_direct_healthy_for(0)
}

pub(crate) fn usb_direct_healthy_for(source:usize)->bool{
    source<2 && USB_DIRECT_FAILED.load(Ordering::Acquire)&(1<<source)==0
}
pub(crate) fn disable_usb_direct_reader_for(source:usize) {
    if source<2 {USB_DIRECT_FAILED.fetch_or(1<<source,Ordering::AcqRel);}
}
pub(crate) fn disable_usb_direct_reader() {
    disable_usb_direct_reader_for(0)
}

// Direct data requests outrank background fill on the same physical USB.
// A physical fill read already holding USB_IO finishes its bounded chunk.
static USB_DIRECT_PENDING: AtomicU32 = AtomicU32::new(0);

#[cfg(all(not(test), target_os = "freebsd"))]
pub(crate) struct UsbReadPriority;
#[cfg(all(not(test), target_os = "freebsd"))]
impl UsbReadPriority {
    pub(crate) fn new() -> Self {
        USB_DIRECT_PENDING.fetch_add(1, Ordering::AcqRel);
        Self
    }
}
#[cfg(all(not(test), target_os = "freebsd"))]
impl Drop for UsbReadPriority {
    fn drop(&mut self) {
        USB_DIRECT_PENDING.fetch_sub(1, Ordering::AcqRel);
    }
}

#[cfg(all(not(test), target_os = "freebsd"))]
pub(crate) fn read_usb_for_filler(
    volume: u16, offset: u64, out: &mut [u8], allowed: &dyn Fn() -> bool,
) -> Result<()> {
    while allowed() && usb_filler_requested() {
        if USB_DIRECT_PENDING.load(Ordering::Acquire) == 0 {
            if let Some(_io) = USB_IO.try_lock() {
                if USB_DIRECT_PENDING.load(Ordering::Acquire) == 0
                    && allowed() && usb_filler_requested()
                {
                    return usb_read_one(volume, offset, out);
                }
            }
        }
        // Never hold USB_IO or PACK_M while waiting for direct readers.
        unsafe { sys::sceKernelUsleep(1000) };
    }
    Err(Error::Io)
}
