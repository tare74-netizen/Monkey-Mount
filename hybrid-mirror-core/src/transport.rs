// SPDX-License-Identifier: GPL-3.0-or-later
//! Read-only BNP2 transport for an already selected immutable file.
//! Use only with a trusted server and a source revision validated by the caller.
use std::{io::{self, Read, Write}, net::TcpStream, time::Duration};
use super::Range;
const HINT:u64=1<<63;
fn bad()->io::Error{io::Error::new(io::ErrorKind::InvalidData,"invalid BNP2 read response")}
pub struct Connection { stream:TcpStream, next:u32, failed:bool }
impl Connection{
    pub fn new(stream:TcpStream,timeout:Duration)->io::Result<Self>{
        stream.set_read_timeout(Some(timeout))?;
        stream.set_write_timeout(Some(timeout))?;
        stream.set_nodelay(true)?;
        Ok(Self{stream,next:1,failed:false})
    }
    /// Ordinary op 3 remains the default; op 5 requires a confirmed capability.
    /// The caller sets pressure only when its admission policy requests advice.
    pub fn read(&mut self,path:&str,file_size:u64,range:Range,out:&mut[u8],advice_supported:bool,pressure:bool)->io::Result<bool>{
        if self.failed{return Err(io::Error::new(io::ErrorKind::NotConnected,"reconnect required"))}
        if path.is_empty()||path.len()>4096||file_size>=HINT||range.len==0||out.len()!=range.len as usize||range.len>256*1024||range.offset.checked_add(range.len as u64).filter(|n|*n<=file_size).is_none(){return Err(bad())}
        let op=if advice_supported&&pressure{5u32}else{3};
        let id=self.next;self.next=self.next.wrapping_add(1);
        let mut h=[0u8;28];h[..4].copy_from_slice(b"BNP2");
        h[4..8].copy_from_slice(&op.to_be_bytes());h[8..12].copy_from_slice(&id.to_be_bytes());
        h[12..20].copy_from_slice(&range.offset.to_be_bytes());h[20..24].copy_from_slice(&(path.len() as u32).to_be_bytes());
        h[24..28].copy_from_slice(&range.len.to_be_bytes());
        let res=(||{
            self.stream.write_all(&h)?;self.stream.write_all(path.as_bytes())?;
            let mut r=[0u8;24];self.stream.read_exact(&mut r)?;
            let n=u32::from_be_bytes(r[20..24].try_into().unwrap());
            let v=u64::from_be_bytes(r[12..20].try_into().unwrap());
            if &r[..4]!=b"BNP2"||u32::from_be_bytes(r[4..8].try_into().unwrap())!=0||u32::from_be_bytes(r[8..12].try_into().unwrap())!=id||n!=range.len||(v&!HINT)!=file_size||(op==3&&v&HINT!=0){return Err(bad())}
            self.stream.read_exact(out)?;
            Ok(v&HINT!=0)
        })();
        if res.is_err(){self.failed=true;}
        res
    }
}
