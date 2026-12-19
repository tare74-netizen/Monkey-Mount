//! Banana Network: only built into the separate network SPRX. Never returns
//! successful zero-filled data; only verified immutable local replicas may assist. The ordinary AMPR
//! binaries are not modified. Runs in AMPR's existing pack worker, outside PACK_M.
mod conn;
use conn::Conn;
use ampr_format::{banana_wire::{self,request}, Error,Result};
use core::{ffi::c_int,sync::atomic::{AtomicU32,Ordering}};
use super::{sync::{Mutex,Once,SyncCell,spin_pause_or_yield},sys};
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
            if s.conn.is_none(){s.conn=Some(Conn::open(cfg.ip,cfg.port,cfg.timeout)?);s.verified.fill(0);log(cfg,b"BNET connected AMPR 0.5.3 Network\n");}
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
struct ReplicaPlan { fd:c_int, roots:usize, volumes:u32, stride:u64 }
static PLAN_INIT:Once=Once::new();
static PLAN:SyncCell<Option<ReplicaPlan>>=SyncCell::new(None);
static LOCAL_FAILED:AtomicU32=AtomicU32::new(0);
static LOCAL_BUSY:[AtomicU32;REPLICA_MAX_ROOTS]=[const{AtomicU32::new(0)};REPLICA_MAX_ROOTS];
static LOCAL_COST:[core::sync::atomic::AtomicU64;REPLICA_MAX_ROOTS]=[const{core::sync::atomic::AtomicU64::new(0)};REPLICA_MAX_ROOTS];
static NETWORK_BUSY:AtomicU32=AtomicU32::new(0);
static NETWORK_COST:core::sync::atomic::AtomicU64=core::sync::atomic::AtomicU64::new(0);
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
struct LocalSlot {lock:Mutex,state:SyncCell<LocalState>,key:AtomicU32}
impl LocalSlot {
    const fn new()->Self{Self{lock:Mutex::new(),state:SyncCell::new(LocalState::new()),key:AtomicU32::new(0)}}
}
// Existing pack workers are the only callers. These are reusable read-only
// descriptors, not extra worker threads or data buffers.
static LOCAL_SLOTS:[LocalSlot;8]=[const{LocalSlot::new()};8];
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
            if &h[..8]!=b"BREP0001"||h[14..16]!=[0;2]||h[16..32]!=index.archive_id()[..]{return Err(Error::Invalid)}
            let volumes=u32::from_le_bytes(h[8..12].try_into().unwrap());
            let roots=u16::from_le_bytes(h[12..14].try_into().unwrap())as usize;
            if volumes!=index.volume_count()||volumes==0||volumes>4096||roots==0||roots>REPLICA_MAX_ROOTS{return Err(Error::Invalid)}
            let stride=(2+REPLICA_ROOT_BYTES)as u64+u64::from(volumes)*REPLICA_STAMP_BYTES as u64;
            if file_stamp(fd)?[0]!=32+stride*roots as u64{return Err(Error::Invalid)}
            Ok(ReplicaPlan{fd,roots,volumes,stride})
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
fn score(cost:&core::sync::atomic::AtomicU64,busy:&AtomicU32)->u64 {
    let n=busy.load(Ordering::Relaxed)as u64;
    let c=cost.load(Ordering::Relaxed);
    // Probe each idle, unmeasured source once; then prefer lowest estimated
    // outstanding service time. No fixed source share or rate cap.
    if c==0{if n==0{1}else{u64::MAX}}else{c.saturating_mul(n+1)}
}
fn record_cost(cost:&core::sync::atomic::AtomicU64,started:u64,bytes:usize){
    let elapsed=sys::monotonic_ns().saturating_sub(started);
    if started==0||elapsed==0{return}
    let sample=(elapsed/((bytes as u64).saturating_add(1023)/1024).max(1)).max(1);
    let _=cost.fetch_update(Ordering::Relaxed,Ordering::Relaxed,|old|Some(if old==0{sample}else{old.saturating_mul(7).saturating_add(sample)/8}));
}
fn best_local(plan:&ReplicaPlan,skip:u32)->Option<(usize,u64)>{
    let failed=LOCAL_FAILED.load(Ordering::Acquire)|skip;
    (0..plan.roots).filter(|&i|failed&(1u32<<i)==0)
        .map(|i|(i,score(&LOCAL_COST[i],&LOCAL_BUSY[i]))).min_by_key(|&(_,s)|s)
}
fn try_local_read(adaptive:bool,plan:&ReplicaPlan,root:usize,volume:u16,offset:u64,out:&mut[u8],index:&super::pack::zstd::ZstdIndex)->Option<Result<()>>{
    if LOCAL_FAILED.load(Ordering::Acquire)&(1u32<<root)!=0{return Some(Err(Error::Io))}
    let key=1+(root as u32)*4096+u32::from(volume);
    for pass in 0..2{
        for slot in &LOCAL_SLOTS{
            if pass==0&&slot.key.load(Ordering::Relaxed)!=key{continue}
            if let Some(_g)=slot.lock.try_lock(){
                if LOCAL_FAILED.load(Ordering::Acquire)&(1u32<<root)!=0{return Some(Err(Error::Io))}
                LOCAL_BUSY[root].fetch_add(1,Ordering::Relaxed);
                let started=if adaptive {sys::monotonic_ns()}else{0};
                let state=unsafe{&mut*slot.state.get()};
                let r=local_read(state,plan,root,volume,offset,out,index);
                if r.is_ok(){slot.key.store(key,Ordering::Relaxed);if adaptive{record_cost(&LOCAL_COST[root],started,out.len());}}
                else{state.close();slot.key.store(0,Ordering::Relaxed);LOCAL_FAILED.fetch_or(1u32<<root,Ordering::AcqRel);}
                LOCAL_BUSY[root].fetch_sub(1,Ordering::Relaxed);
                return Some(r)
            }
        }
    }
    None
}
fn try_network_read(adaptive:bool,cfg:&Config,path:&[u8],volume:u16,offset:u64,out:&mut[u8],index:&super::pack::zstd::ZstdIndex)->Option<Result<()>>{
    for slot in &SLOTS[..cfg.workers]{
        if let Some(_g)=slot.lock.try_lock(){
            NETWORK_BUSY.fetch_add(1,Ordering::Relaxed);
            let started=if adaptive {sys::monotonic_ns()}else{0};
            let r=read_slot(unsafe{&mut*slot.state.get()},cfg,path,u32::from(volume),offset,out,index);
            if adaptive&&r.is_ok(){record_cost(&NETWORK_COST,started,out.len());}
            NETWORK_BUSY.fetch_sub(1,Ordering::Relaxed);
            return Some(r)
        }
    }
    None
}

#[inline(never)]
pub(crate) fn read_zstd(volume:u16,offset:u64,out:&mut[u8])->Result<()> {
    let cfg=config()?;let index=super::pack::zstd::zstd_index().ok_or(Error::Invalid)?;
    let mut name=[0u8;32];let name=ampr_format::zstd::volume_name(u32::from(volume),&mut name)?.as_bytes();
    let mut path=[0u8;4096];let mut len=cfg.root_len;
    path[..len].copy_from_slice(&cfg.root[..len]);if len!=0{path[len]=b'/';len+=1;}
    path[len..len+name.len()].copy_from_slice(name);len+=name.len();
    // BNET bits 3-4: adaptive, local first, network first, network only.
    let mode=(cfg.flags>>3)&3;
    let adaptive=mode==0;
    let plan=if mode==3 {None}else{local_plan(index)};
    let mut spins=0;
    let mut network_failed=false;
    loop{
        let mut skip=0u32;
        // A failed range is retried in its entirety into the same scratch.
        // Prefer estimated completion, but never wait for an occupied lane
        // while another source can start the requested read.
        while let Some((root,cost))=plan.and_then(|p|{
            if adaptive{return best_local(p,skip)}
            let excluded=LOCAL_FAILED.load(Ordering::Acquire)|skip;
            (0..p.roots).find(|&i|excluded&(1u32<<i)==0).map(|i|(i,0u64))
        }){
            if !network_failed&&(adaptive||skip==0)&&(mode==2||(adaptive&&score(&NETWORK_COST,&NETWORK_BUSY)<cost)){
                if let Some(r)=try_network_read(adaptive,cfg,&path[..len],volume,offset,out,index){
                    if r.is_ok(){return r}
                    network_failed=true;
                }
            }
            if let Some(r)=try_local_read(adaptive,plan.unwrap(),root,volume,offset,out,index){
                if r.is_ok(){
                    return r
                }
            }
            skip|=1u32<<root;
        }
        if !network_failed{
            if let Some(r)=try_network_read(adaptive,cfg,&path[..len],volume,offset,out,index){
                if r.is_ok(){return r}
                network_failed=true;
                continue
            }
        }
        if network_failed{return Err(Error::Io)}
        spin_pause_or_yield(&mut spins);
    }
}

// Called only after the upstream pack and reactor workers have stopped.
pub(crate) fn shutdown(){
    for slot in &SLOTS{let _g=slot.lock.lock();let s=unsafe{&mut*slot.state.get()};s.conn=None;s.verified.fill(0);}
    for slot in &LOCAL_SLOTS{let _g=slot.lock.lock();unsafe{(&mut*slot.state.get()).close();}slot.key.store(0,Ordering::Relaxed);}
    unsafe{if let Some(p)=(&mut*PLAN.get()).take(){sys::real_physical_close(p.fd);}}
}
