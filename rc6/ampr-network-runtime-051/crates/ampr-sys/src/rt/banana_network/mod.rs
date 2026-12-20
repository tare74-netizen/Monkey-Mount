//! Banana Network: only built into the separate network SPRX. Never returns
//! successful zero-filled data; only verified immutable local replicas may assist. The ordinary AMPR
//! binaries are not modified. Runs in AMPR's existing pack worker, outside PACK_M.
mod conn;
mod lanes;
pub(crate) mod meter;
use conn::Conn;
use ampr_format::{banana_wire::{self,request}, Error,Result};
use core::{ffi::c_int,sync::atomic::{AtomicU32,Ordering}};
use super::{sync::{Mutex,Once,SyncCell},sys};
const MAX_ROOT:usize=4000;
struct Config { ip:[u8;4],port:u16,timeout:u8,flags:u8,mode:u8,workers:usize,root_len:usize,root:[u8;MAX_ROOT] }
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
            if port==0||!(1..=60).contains(&timeout)||!(1..=8).contains(&workers)||root_len>MAX_ROOT||!matches!(h[17],0|2|3){return Err(Error::Invalid)}
            let mut cfg=Config{ip,port,timeout,flags,mode:h[17],workers,root_len,root:[0;MAX_ROOT]};
            read_exact_at(fd,&mut cfg.root[..root_len],20)?;
            if root_len!=0&&!banana_wire::valid_path(&cfg.root[..root_len]){return Err(Error::Invalid)}
            Ok(cfg)
        })();
        unsafe{sys::real_physical_close(fd);if let Ok(c)=r{if c.flags&32!=0 {meter::start(c.mode);} *CONFIG.get()=Some(c)}}
    });
    unsafe{(&*CONFIG.get()).as_ref().ok_or(Error::Invalid)}
}
#[inline(never)]
fn log(cfg:&Config, line:&[u8]) {
    // Logging and verbose debug are independent; only enabled logging writes
    // to the game cache. Debug gives per-window records; no output when off.
    if cfg.flags&3==0{return}
    let _g=LOG_M.lock();
    if cfg.flags&1!=0 { let _=unsafe{super::index::write_all(1,line)}; }
    if cfg.flags&2==0 {return}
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
fn read_slot(s:&mut SlotState,cfg:&Config,path:&[u8],volume:u32,offset:u64,out:&mut[u8],index:&super::pack::zstd::ZstdIndex)->Result<()> {
    let expected=index.volume_size(volume)?;
    if offset.checked_add(out.len() as u64).is_none_or(|end|end>expected){return Err(Error::OutOfRange)}
    let attempts=if cfg.flags&4!=0{2}else{1};
    for attempt in 0..attempts {
        let r=(||{
            if s.conn.is_none(){s.conn=Some(Conn::open(cfg.ip,cfg.port,cfg.timeout)?);s.verified.fill(0);log(cfg,b"BNET connected AMPR 0.5.1 Network\n");}
            let c=s.conn.as_mut().ok_or(Error::Io)?;
            let i=(volume/64)as usize;let bit=1u64<<(volume%64);
            let seen=s.verified.get_mut(i).ok_or(Error::OutOfRange)?;
            if *seen&bit==0 {
                let mut header=[0u8;64];c.reset()?;s.id=s.id.wrapping_add(1);
                if request(c,s.id,3,path,0,&mut header)?!=expected{return Err(Error::Invalid)}
                ampr_format::zstd::volume_header(&header,index,volume)?;*seen|=bit;
            }
            c.reset()?;s.id=s.id.wrapping_add(1);
            if request(c,s.id,3,path,offset,out)?!=expected{return Err(Error::Invalid)}
            Ok(())
        })();
        if r.is_ok(){return r}
        logf(cfg,format_args!("BNET FAIL volume={} offset={} bytes={} attempt={} error={:?} errno={}\n",volume,offset,out.len(),attempt+1,r,sys::errno()));
        s.conn=None;s.verified.fill(0);
    }
    Err(Error::Io)
}

// Verified, read-only local replicas of this archive. The management layer
// prepares the plan by comparing the actual immutable byte streams.
const REPLICA_ROOT_BYTES:usize=1024;
const REPLICA_STAMP_BYTES:usize=56;
const REPLICA_MAX_ROOTS:usize=16;
pub(crate) fn fixed_enabled() -> bool {
    config().is_ok_and(|cfg| cfg.mode==3)
}

struct ReplicaPlan { map:[u8;2], fd:c_int, roots:usize, volumes:u32, stride:u64 }
static PLAN_INIT:Once=Once::new();
static PLAN:SyncCell<Option<ReplicaPlan>>=SyncCell::new(None);
static LOCAL_FAILED:AtomicU32=AtomicU32::new(0);
// Reads pinned on each replica root: the root with fewest is used next.
static ROOT_PINS:[AtomicU32;REPLICA_MAX_ROOTS]=[const{AtomicU32::new(0)};REPLICA_MAX_ROOTS];
struct LocalState {fd:c_int,root:usize,volume:u16,stamp:[u64;7]}
impl LocalState {
    const fn new()->Self{Self{fd:-1,root:usize::MAX,volume:u16::MAX,stamp:[0;7]}}
    fn close(&mut self){
        if self.fd>=0 {
            unsafe{sys::real_physical_close(self.fd);}
            super::fd_cache::ampr_index_fd_pack_note_close();
        }
        *self=Self::new();
    }
}
struct LocalSlot {lock:Mutex,state:SyncCell<LocalState>,key:AtomicU32,pins:AtomicU32}
impl LocalSlot {
    const fn new()->Self{Self{lock:Mutex::new(),state:SyncCell::new(LocalState::new()),key:AtomicU32::new(0),pins:AtomicU32::new(0)}}
}
// Existing pack workers are the only callers. These are reusable read-only
// descriptors, not extra worker threads or data buffers.
// A Fixed read cannot spill to LAN. Allow one pin per live pipeline
// even when all of them read distinct volumes. No extra data buffers.
const SLOT_COUNT:usize = if super::pack::AMPR_EMU_PACK_PIPELINE_SLOTS > 8 {
    super::pack::AMPR_EMU_PACK_PIPELINE_SLOTS
} else { 8 };
const _: () = assert!(SLOT_COUNT <= u8::MAX as usize);
static LOCAL_SLOTS:[LocalSlot;SLOT_COUNT]=[const{LocalSlot::new()};SLOT_COUNT];
fn file_stamp(fd:c_int)->Result<[u64;7]>{
    let mut st=super::index::Stat::default();
    if unsafe{sys::real_physical_fstat(fd,(&mut st as *mut super::index::Stat).cast())}!=0
        ||!st.is_reg()||st.st_size<0{return Err(Error::Io)}
    Ok([st.st_size as u64,st.st_dev as u64,st.st_ino as u64,
        st.st_mtim.tv_sec as u64,st.st_mtim.tv_nsec as u64,
        st.st_ctim.tv_sec as u64,st.st_ctim.tv_nsec as u64])
}
fn local_plan(index:&super::pack::zstd::ZstdIndex)->Option<&'static ReplicaPlan>{
    PLAN_INIT.call_once(||{
        let fd=unsafe{sys::real_posix_open(c"/app0/banana-replicas.bin".as_ptr(),0,0)};
        if fd<0{return}
        let parsed=(||->Result<ReplicaPlan>{
            let mut h=[0u8;32];read_exact_at(fd,&mut h,0)?;
            if &h[..8]!=b"BREP0001"||(h[14..16]!=[3,0] && h[14..16]!=[1,1])||h[16..32]!=index.archive_id()[..]{return Err(Error::Invalid)}
            let volumes=u32::from_le_bytes(h[8..12].try_into().unwrap());
            let roots=u16::from_le_bytes(h[12..14].try_into().unwrap())as usize;
            if volumes!=index.volume_count()||volumes==0||volumes>4096||roots!=1{return Err(Error::Invalid)}
            let stride=(2+REPLICA_ROOT_BYTES)as u64+u64::from(volumes)*REPLICA_STAMP_BYTES as u64;
            if file_stamp(fd)?[0]!=32+stride*roots as u64{return Err(Error::Invalid)}
            Ok(ReplicaPlan{map:[h[14],h[15]],fd,roots,volumes,stride})
        })();
        match parsed{
            Ok(p)=>unsafe{*PLAN.get()=Some(p)},
            Err(_)=>{unsafe{sys::real_physical_close(fd);}}
        }
    });
    unsafe{(&*PLAN.get()).as_ref()}
}
fn local_read(s:&mut LocalState,plan:&ReplicaPlan,root:usize,volume:u16,offset:u64,out:&mut[u8],index:&super::pack::zstd::ZstdIndex)->Result<()> {
    let v=u32::from(volume);
    if root>=plan.roots||v>=plan.volumes{return Err(Error::OutOfRange)}
    let expected=index.volume_size(v)?;
    if offset.checked_add(out.len()as u64).is_none_or(|end|end>expected){return Err(Error::OutOfRange)}
    if s.fd<0||s.root!=root||s.volume!=volume{
        s.close();
        let base=32+root as u64*plan.stride;
        let mut rec=[0u8;2+REPLICA_ROOT_BYTES];read_exact_at(plan.fd,&mut rec,base)?;
        let n=u16::from_le_bytes([rec[0],rec[1]])as usize;
        if n==0||n>960{return Err(Error::Invalid)}
        let r=&rec[2..2+n];
        if r[0]!=b'/'||r.contains(&0)||core::str::from_utf8(r).is_err()
            ||r[1..].split(|&c|c==b'/').any(|p|p.is_empty()||p==b"."||p==b".."){return Err(Error::Invalid)}
        let mut stamp_bytes=[0u8;REPLICA_STAMP_BYTES];
        read_exact_at(plan.fd,&mut stamp_bytes,base+(2+REPLICA_ROOT_BYTES)as u64+u64::from(v)*REPLICA_STAMP_BYTES as u64)?;
        let mut stamp=[0u64;7];
        for(i,x)in stamp.iter_mut().enumerate(){*x=u64::from_le_bytes(stamp_bytes[i*8..i*8+8].try_into().unwrap());}
        if stamp[0]!=expected{return Err(Error::Invalid)}
        let mut name=[0u8;32];let name=ampr_format::zstd::volume_name(v,&mut name)?.as_bytes();
        let mut path=[0u8;1024];path[..n].copy_from_slice(r);path[n]=b'/';path[n+1..n+1+name.len()].copy_from_slice(name);
        if !super::fd_cache::ampr_index_fd_cache_release_open_fd_budget_headroom(1){return Err(Error::Io)}
        let fd=unsafe{sys::real_posix_open(path.as_ptr().cast(),0,0)};
        if fd<0{return Err(Error::Io)}
        super::fd_cache::ampr_index_fd_pack_note_open();
        s.fd=fd;s.root=root;s.volume=volume;s.stamp=stamp;
        // RC49: identity check only when opening a source.
        if file_stamp(s.fd)?!=s.stamp{return Err(Error::Invalid)}
        let mut header=[0u8;64];read_exact_at(fd,&mut header,0)?;
        ampr_format::zstd::volume_header(&header,index,v)?;
    }
    read_exact_at(s.fd,out,offset)?;
    Ok(())
}
/// A verified replica opened for the pread pool: its fd stays open while pinned.
fn pin_replica(volume:u16,index:&super::pack::zstd::ZstdIndex)->Option<(c_int,u8)>{
    let plan=local_plan(index)?;
    if LOCAL_FAILED.load(Ordering::Acquire)&1!=0 {return None}
    let strict=fixed_enabled();
    let slots=if strict { &LOCAL_SLOTS[..] } else { &LOCAL_SLOTS[..8] };
    let root=0usize;
    let key=1+(root as u32)*4096+u32::from(volume);
    for (n,slot) in slots.iter().enumerate(){
        if slot.key.load(Ordering::Relaxed)!=key{continue}
        if let Some(_g)=slot.lock.try_lock(){
            let st=unsafe{&*slot.state.get()};
            if slot.key.load(Ordering::Relaxed)==key&&st.fd>=0{
                slot.pins.fetch_add(1,Ordering::AcqRel);ROOT_PINS[root].fetch_add(1,Ordering::Relaxed);
                return Some((st.fd,n as u8+1))
            }
        }
    }
    for (n,slot) in slots.iter().enumerate(){
        // Fixed cannot substitute another source. On a descriptor miss,
        // wait for a contended slot to finish opening, then recheck its key.
        // Never hold this lock during the queued payload read.
        let _g=match slot.lock.try_lock() {
            Some(g)=>g,
            None if strict=>slot.lock.lock(),
            None=>continue,
        };
        if strict && slot.key.load(Ordering::Relaxed)==key {
            let fd=unsafe{(*slot.state.get()).fd};
            if fd>=0 {
                slot.pins.fetch_add(1,Ordering::AcqRel);
                ROOT_PINS[root].fetch_add(1,Ordering::Relaxed);
                return Some((fd,n as u8+1))
            }
        }
        if slot.pins.load(Ordering::Acquire)!=0{continue}
        let st=unsafe{&mut*slot.state.get()};
        st.close();slot.key.store(0,Ordering::Relaxed);
        // Opens and verifies (identity, volume header); no bytes are read.
        if local_read(st,plan,root,volume,0,&mut [],index).is_err(){
            st.close();LOCAL_FAILED.fetch_or(1u32<<root,Ordering::AcqRel);return None
        }
        slot.key.store(key,Ordering::Relaxed);slot.pins.store(1,Ordering::Release);
        ROOT_PINS[root].fetch_add(1,Ordering::Relaxed);
        return Some((st.fd,n as u8+1))
    }
    None
}
/// A finished (or abandoned) read on a pinned replica.
pub(crate) fn unpin_replica(pin:u8){
    let Some(slot)=(pin as usize).checked_sub(1).and_then(|n|LOCAL_SLOTS.get(n))else{return};
    let key=slot.key.load(Ordering::Relaxed);
    if key!=0{ROOT_PINS[((key-1)/4096)as usize].fetch_sub(1,Ordering::Relaxed);}
    slot.pins.fetch_sub(1,Ordering::AcqRel);
}

/// Where one window read goes.
pub(crate) struct Route {
    /// Replica fd, or -1 (the network only).
    pub fd:c_int,
    /// Replica pin to release (`unpin_replica`), 0 for none.
    pub pin:u8,
    /// 0 pool threads only, 1 pool thread or lane (whichever is free first),
    /// 2 lane only (reactor `queue_pack_pread_src`).
    pub src:u8,
}
/// Fixed uses the global Forge chunk number. Dynamic lets both readers claim the task.
pub(crate) fn route_read(volume:u16,offset:u64,len:usize,fixed:Option<u8>)->Result<Route> {
    let cfg=config()?;let index=super::pack::zstd::zstd_index().ok_or(Error::Invalid)?;
    if offset.checked_add(len as u64).is_none_or(|end|end>index.volume_size(u32::from(volume)).unwrap_or(0)){return Err(Error::OutOfRange)}
    if cfg.mode!=0 {
        let plan=local_plan(index).ok_or(Error::Invalid)?;
        if cfg.mode==2 {
            if plan.map!=[1,1] {return Err(Error::Invalid)}
            let net=lanes::ensure_started(cfg.workers);
            return match pin_replica(volume,index) {
                Some((fd,pin))=>Ok(Route{fd,pin,src:if net {1} else {0}}),
                None if net=>Ok(Route{fd:-1,pin:0,src:2}),
                None=>Err(Error::Io),
            };
        }
        // Older Fixed mounts carry [3,0]. New mounts share Dynamic's USB plan.
        if (plan.map!=[1,1] && plan.map!=[3,0]) || !matches!(fixed,Some(0|2)) {return Err(Error::Invalid)}
        if fixed==Some(0) {
            let (fd,pin)=pin_replica(volume,index).ok_or(Error::Io)?;
            return Ok(Route{fd,pin,src:0});
        }
    }
    if !lanes::ensure_started(cfg.workers){return Err(Error::Io)}
    Ok(Route{fd:-1,pin:0,src:2})
}

// Called only after the upstream pack and reactor workers have stopped.
pub(crate) fn shutdown(){
    lanes::stop();
    meter::stop();
    for slot in &SLOTS{let _g=slot.lock.lock();let s=unsafe{&mut*slot.state.get()};s.conn=None;s.verified.fill(0);}
    for slot in &LOCAL_SLOTS{let _g=slot.lock.lock();unsafe{(&mut*slot.state.get()).close();}slot.key.store(0,Ordering::Relaxed);}
    unsafe{if let Some(p)=(&mut*PLAN.get()).take(){sys::real_physical_close(p.fd);}}
}
