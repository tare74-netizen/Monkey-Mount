//! Banana Network: only built into the separate network SPRX. Never returns
//! successful zero-filled data or falls back to local PAKs. The ordinary AMPR
//! binaries are not modified. Runs in AMPR's existing pack worker, outside PACK_M.
mod conn;
mod disk_cache;
use conn::Conn;
use disk_cache::{CachePolicy, BLOCK_SIZE};
use ampr_format::{banana_wire::{self,request}, Error,Result};
use core::{ffi::c_int,sync::atomic::{AtomicU32,Ordering}};
use super::{sync::{Mutex,Once,SyncCell,spin_pause_or_yield},sys};
const MAX_ROOT:usize=4000;
const FLAG_DISABLE_DISK_CACHE:u8=0x08;
struct Config { ip:[u8;4],port:u16,timeout:u8,flags:u8,workers:usize,root_len:usize,root:[u8;MAX_ROOT],cache:CachePolicy }
static INIT:Once=Once::new();
static CONFIG:SyncCell<Option<Config>>=SyncCell::new(None);
// Each slot owns one persistent connection and one 256 KiB SSD block staging
// buffer. No lock is held across an unrelated slot's network I/O.
struct Slot { lock:Mutex, state:SyncCell<SlotState> }
struct SlotState { conn:Option<Conn>, id:u32, verified:[u64;64], fetch_buf:[u8;BLOCK_SIZE] }
impl Slot { const fn new()->Self{Self{lock:Mutex::new(),state:SyncCell::new(SlotState{conn:None,id:0,verified:[0;64],fetch_buf:[0;BLOCK_SIZE]})}} }
static SLOTS:[Slot;8]=[const{Slot::new()};8];
static LOG_M:Mutex=Mutex::new();
static LOG_LINES:AtomicU32=AtomicU32::new(0);
fn read_exact_at(fd:c_int, mut out:&mut[u8], mut offset:u64)->Result<()> {
    while !out.is_empty(){let n=unsafe{sys::real_physical_pread(fd,out.as_mut_ptr().cast(),out.len(),offset as i64)};
        if n>0 && n as usize<=out.len(){offset+=n as u64;out=&mut out[n as usize..];}
        else if n<0 && sys::errno()==4{continue}else{return Err(Error::Io)}
    }Ok(())
}
fn parse_bcache_blob(raw:&[u8;18])->Option<CachePolicy>{
    if &raw[0..8]!=b"BCACHE01"||raw[9]!=0{return None}
    let enabled=(raw[8]&1)!=0;
    let verify_crc=(raw[8]&2)!=0;
    let mut b8=[0u8;8];
    b8.copy_from_slice(&raw[10..18]);
    let max_bytes=u64::from_be_bytes(b8);
    if !enabled||max_bytes==0{return Some(CachePolicy::disabled())}
    Some(CachePolicy{enabled:true,verify_crc,max_bytes})
}
fn read_standalone_bcache()->Option<CachePolicy>{
    let fd=unsafe{sys::real_posix_open(c"/app0/banana-cache.bin".as_ptr(),0,0)};
    if fd<0{return None}
    let mut raw=[0u8;18];
    let ok=read_exact_at(fd,&mut raw,0).is_ok();
    unsafe{sys::real_physical_close(fd);}
    if !ok{return None}
    parse_bcache_blob(&raw)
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
            let mut cache=if (flags&FLAG_DISABLE_DISK_CACHE)!=0{CachePolicy::disabled()}else{CachePolicy::default_enabled()};
            let mut cfg=Config{ip,port,timeout,flags,workers,root_len,root:[0;MAX_ROOT],cache};
            read_exact_at(fd,&mut cfg.root[..root_len],20)?;
            if root_len!=0&&!banana_wire::valid_path(&cfg.root[..root_len]){return Err(Error::Invalid)}
            let mut trailer=[0u8;18];
            if read_exact_at(fd,&mut trailer,20+root_len as u64).is_ok(){
                if let Some(parsed)=parse_bcache_blob(&trailer){cache=parsed;}
            }
            if let Some(standalone)=read_standalone_bcache(){cache=standalone;}
            if (flags&FLAG_DISABLE_DISK_CACHE)!=0{cache=CachePolicy::disabled();}
            cfg.cache=cache;
            Ok(cfg)
        })();
        unsafe{sys::real_physical_close(fd);if let Ok(c)=r{*CONFIG.get()=Some(c)}}
    });
    unsafe{(&*CONFIG.get()).as_ref().ok_or(Error::Invalid)}
}
#[inline(never)]
pub(super) fn log(cfg:&Config, line:&[u8]) {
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
pub(super) fn logf(cfg:&Config, args:core::fmt::Arguments<'_>){
    if cfg.flags&3==0{return}
    use core::fmt::Write;
    let mut line=LogLine{buf:[0;192],len:0};let _=line.write_fmt(args);log(cfg,&line.buf[..line.len]);
}
#[inline(never)]
pub(crate) fn read_zstd(volume:u16,offset:u64,out:&mut[u8])->Result<()> {
    let cfg=config()?;let index=super::pack::zstd::zstd_index().ok_or(Error::Invalid)?;
    let mut name=[0u8;32];let name=ampr_format::zstd::volume_name(u32::from(volume),&mut name)?.as_bytes();
    let mut path=[0u8;4096];let mut len=cfg.root_len;
    path[..len].copy_from_slice(&cfg.root[..len]);if len!=0{path[len]=b'/';len+=1;}
    path[len..len+name.len()].copy_from_slice(name);len+=name.len();
    let mut spins=0;
    loop{
        for slot in &SLOTS[..cfg.workers]{
            if let Some(_g)=slot.lock.try_lock(){
                let s=unsafe{&mut *slot.state.get()};
                let SlotState{conn,id,verified,fetch_buf}=s;
                let mut net_slot=SlotStateView{conn,id,verified};
                return disk_cache::read_through(
                    cfg,
                    index,
                    u32::from(volume),
                    offset,
                    out,
                    fetch_buf,
                    |net_off,dst|read_slot_view(&mut net_slot,cfg,&path[..len],u32::from(volume),net_off,dst,index),
                );
            }
        }
        spin_pause_or_yield(&mut spins);
    }
}

struct SlotStateView<'a>{conn:&'a mut Option<Conn>,id:&'a mut u32,verified:&'a mut [u64;64]}

#[inline(never)]
fn read_slot_view(s:&mut SlotStateView<'_>,cfg:&Config,path:&[u8],volume:u32,offset:u64,out:&mut[u8],index:&super::pack::zstd::ZstdIndex)->Result<()> {
    let expected=index.volume_size(volume)?;
    if offset.checked_add(out.len() as u64).is_none_or(|end|end>expected){return Err(Error::OutOfRange)}
    let attempts=if cfg.flags&4!=0{2}else{1};
    for attempt in 0..attempts {
        let r=(||{
            if s.conn.is_none(){*s.conn=Some(Conn::open(cfg.ip,cfg.port,cfg.timeout)?);s.verified.fill(0);log(cfg,b"BNET connected AMPR 0.5.1 Network\n");}
            let c=s.conn.as_mut().ok_or(Error::Io)?;
            let i=(volume/64)as usize;let bit=1u64<<(volume%64);
            let seen=s.verified.get_mut(i).ok_or(Error::OutOfRange)?;
            if *seen&bit==0 {
                let mut header=[0u8;64];c.reset()?;*s.id=s.id.wrapping_add(1);
                if request(c,*s.id,3,path,0,&mut header)?!=expected{return Err(Error::Invalid)}
                ampr_format::zstd::volume_header(&header,index,volume)?;*seen|=bit;
            }
            c.reset()?;*s.id=s.id.wrapping_add(1);
            if request(c,*s.id,3,path,offset,out)?!=expected{return Err(Error::Invalid)}
            if cfg.flags&1!=0{logf(cfg,format_args!("BNET OK volume={} offset={} bytes={}\n",volume,offset,out.len()));}Ok(())
        })();
        if r.is_ok(){return r}
        logf(cfg,format_args!("BNET FAIL volume={} offset={} bytes={} attempt={} error={:?} errno={}\n",volume,offset,out.len(),attempt+1,r,sys::errno()));
        *s.conn=None;s.verified.fill(0);
    }
    Err(Error::Io)
}

// Called only after the upstream pack and reactor workers have stopped.
pub(crate) fn shutdown(){
    let cfg=unsafe{(&*CONFIG.get()).as_ref()};
    disk_cache::shutdown(cfg);
    for slot in &SLOTS{let _g=slot.lock.lock();let s=unsafe{&mut*slot.state.get()};s.conn=None;s.verified.fill(0);}
}
