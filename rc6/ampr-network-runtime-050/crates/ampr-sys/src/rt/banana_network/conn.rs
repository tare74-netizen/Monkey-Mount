//! Outbound BNP2 transport for the isolated Banana Network runtime.
use ampr_format::{banana_wire::Transport, Error, Result};
use core::ffi::{c_int,c_void};
use super::super::sys::{errno, monotonic_ns, real_physical_close};
const AF_INET:c_int=2;
const SOCK_STREAM:c_int=1;
const SOCK_NONBLOCK:c_int=0x20000000;
const SOL_SOCKET:c_int=0xffff;
const SO_ERROR:c_int=0x1007;
const SO_NOSIGPIPE:c_int=0x0800;
const EINTR:c_int=4;
const EAGAIN:c_int=35;
const EINPROGRESS:c_int=36;
const POLLIN:i16=1;
const POLLOUT:i16=4;

#[repr(C)] struct Addr { len:u8, family:u8, port:u16, addr:u32, zero:[u8;8] }
#[repr(C)] struct PollFd { fd:c_int, events:i16, revents:i16 }
extern "C" {
    fn socket(domain:c_int,kind:c_int,protocol:c_int)->c_int;
    fn connect(fd:c_int,addr:*const Addr,len:u32)->c_int;
    fn getsockopt(fd:c_int,level:c_int,name:c_int,value:*mut c_void,len:*mut u32)->c_int;
    fn setsockopt(fd:c_int,level:c_int,name:c_int,value:*const c_void,len:u32)->c_int;
    fn poll(fds:*mut PollFd,nfds:u32,timeout:c_int)->c_int;
    fn send(fd:c_int,buf:*const c_void,len:usize,flags:c_int)->isize;
    fn recv(fd:c_int,buf:*mut c_void,len:usize,flags:c_int)->isize;
}
pub(crate) struct Conn { fd:c_int, deadline:u64, timeout_ns:u64 }
impl Drop for Conn { fn drop(&mut self) { unsafe { real_physical_close(self.fd); } } }
impl Conn {
    pub(crate) fn reset(&mut self)->Result<()> { let t=monotonic_ns(); if t==0 {return Err(Error::Io)} self.deadline=t.saturating_add(self.timeout_ns); Ok(()) }
    fn wait(&self,events:i16)->Result<()> {
        loop {
            let now=monotonic_ns(); if now==0 || now>=self.deadline {return Err(Error::Io)}
            let ms=((self.deadline-now+999_999)/1_000_000) as c_int;
            let mut p=PollFd{fd:self.fd,events,revents:0};
            let rc=unsafe {poll(&mut p,1,ms)};
            if rc>0 {return if p.revents & events !=0 {Ok(())} else {Err(Error::Io)}}
            if rc==0 || errno()!=EINTR {return Err(Error::Io)}
        }
    }
    pub(crate) fn open(ip:[u8;4],port:u16,timeout:u8)->Result<Self> {
        let fd=unsafe {socket(AF_INET,SOCK_STREAM|SOCK_NONBLOCK,0)};
        if fd<0 {return Err(Error::Io)}
        let mut c=Self{fd,deadline:0,timeout_ns:u64::from(timeout)*1_000_000_000}; c.reset()?;
        let one:c_int=1;
        if unsafe {setsockopt(fd,SOL_SOCKET,SO_NOSIGPIPE,(&one as *const c_int).cast(),4)}<0 {return Err(Error::Io)}
        // Optional low-latency TCP setting; retain working socket path if refused.
        let _ = unsafe {setsockopt(fd,6,1,(&one as *const c_int).cast(),4)};
        let addr=Addr{len:16,family:2,port:port.to_be(),addr:u32::from_ne_bytes(ip),zero:[0;8]};
        if unsafe {connect(fd,&addr,16)}<0 {
            if errno()!=EINPROGRESS {return Err(Error::Io)}
            c.wait(POLLOUT)?;
            let mut err:c_int=0; let mut n=4u32;
            if unsafe {getsockopt(fd,SOL_SOCKET,SO_ERROR,(&mut err as *mut c_int).cast(),&mut n)}<0 || err!=0 || n!=4 {return Err(Error::Io)}
        }
        Ok(c)
    }
}
impl Transport for Conn {
    fn write_all(&mut self,mut b:&[u8])->Result<()> {
        while !b.is_empty() { self.wait(POLLOUT)?;
            let n=unsafe {send(self.fd,b.as_ptr().cast(),b.len(),0)};
            if n>0 && n as usize<=b.len() {b=&b[n as usize..];}
            else if n<0 && matches!(errno(),EINTR|EAGAIN) {continue;} else {return Err(Error::Io)}
        } Ok(())
    }
    fn read_exact(&mut self,mut b:&mut [u8])->Result<()> {
        while !b.is_empty() { self.wait(POLLIN)?;
            let n=unsafe {recv(self.fd,b.as_mut_ptr().cast(),b.len(),0)};
            if n>0 && n as usize<=b.len() {b=&mut b[n as usize..];}
            else if n<0 && matches!(errno(),EINTR|EAGAIN) {continue;} else {return Err(Error::Io)}
        } Ok(())
    }
}

// Telemetry never leaves the console. UDP sends are best effort.
pub(super) fn meter_socket()->c_int {
    let fd=unsafe{socket(AF_INET,2|SOCK_NONBLOCK,0)};
    if fd<0{return -1}
    let addr=Addr{len:16,family:2,port:39149u16.to_be(),addr:u32::from_ne_bytes([127,0,0,1]),zero:[0;8]};
    if unsafe{connect(fd,&addr,16)}!=0 {
        unsafe{real_physical_close(fd);}
        return -1
    }
    fd
}
pub(super) fn meter_send(fd:c_int, data:&[u8]){
    if fd>=0 {unsafe{let _=send(fd,data.as_ptr().cast(),data.len(),0);}}
}
