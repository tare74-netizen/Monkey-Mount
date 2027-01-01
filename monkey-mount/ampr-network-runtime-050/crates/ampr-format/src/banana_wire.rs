//! Allocation-free BNP2 framing shared by host and console transports.
use crate::{Error, Result};
pub const MAX_READ: usize = 4 * 1024 * 1024;
pub const MAX_PATH: usize = 4096;

pub trait Transport {
    fn write_all(&mut self, data: &[u8]) -> Result<()>;
    fn read_exact(&mut self, data: &mut [u8]) -> Result<()>;
}

pub fn valid_path(path: &[u8]) -> bool {
    !path.is_empty() && path.len() <= MAX_PATH && !path.contains(&0)
        && core::str::from_utf8(path).is_ok()
        && !path.split(|&b| b == b'/').any(|p| p.is_empty() || p == b"." || p == b"..")
}

/// One complete STAT or exact READ. The caller must discard the connection
/// on any error; a partially received payload must never be treated as valid.
pub fn request<T: Transport>(io: &mut T, id: u32, op: u32, path: &[u8],
    offset: u64, out: &mut [u8]) -> Result<u64> {
    let len=out.len();
    request_into(io,id,op,path,offset,len,None,|io|io.read_exact(out))
}

/// Read one exact response directly into caller-owned disjoint windows.
/// The caller supplies the total length, and must consume exactly that many
/// bytes in the callback. Any failure invalidates the connection.
pub fn request_into<T:Transport>(io:&mut T,id:u32,op:u32,path:&[u8],offset:u64,
    len:usize,expected_size:Option<u64>,receive:impl FnOnce(&mut T)->Result<()>) -> Result<u64> {
    if !valid_path(path) || len > MAX_READ
        || !((op == 2 && offset == 0 && len == 0) || op == 3)
        || offset.checked_add(len as u64).is_none() {
        return Err(Error::Invalid);
    }
    let mut q = [0u8; 28];
    q[..4].copy_from_slice(b"BNP2");
    q[4..8].copy_from_slice(&op.to_be_bytes());
    q[8..12].copy_from_slice(&id.to_be_bytes());
    q[12..20].copy_from_slice(&offset.to_be_bytes());
    q[20..24].copy_from_slice(&(path.len() as u32).to_be_bytes());
    q[24..28].copy_from_slice(&(len as u32).to_be_bytes());
    io.write_all(&q)?;
    io.write_all(path)?;
    let mut r = [0u8; 24];
    io.read_exact(&mut r)?;
    let status = u32::from_be_bytes([r[4],r[5],r[6],r[7]]);
    let reply_id = u32::from_be_bytes([r[8],r[9],r[10],r[11]]);
    let size = u64::from_be_bytes([r[12],r[13],r[14],r[15],r[16],r[17],r[18],r[19]]);
    let n = u32::from_be_bytes([r[20],r[21],r[22],r[23]]) as usize;
    if &r[..4] != b"BNP2" || reply_id != id || status != 0 || n != len ||
        (op == 3 && offset + n as u64 > size) { return Err(Error::Io); }
    if expected_size.is_some_and(|expected|size!=expected){return Err(Error::Invalid);}
    receive(io)?;
    Ok(size)
}

pub const OP_TELEMETRY: u32 = 9;

/// One metadata batch, carried where a path travels. `Ok(false)`: the server
/// answered but refused it (older server, or learning off).
pub fn post<T: Transport>(io: &mut T, id: u32, body: &[u8]) -> Result<bool> {
    if body.is_empty() || body.len() > MAX_PATH {
        return Err(Error::Invalid);
    }
    let mut q = [0u8; 28];
    q[..4].copy_from_slice(b"BNP2");
    q[4..8].copy_from_slice(&OP_TELEMETRY.to_be_bytes());
    q[8..12].copy_from_slice(&id.to_be_bytes());
    q[20..24].copy_from_slice(&(body.len() as u32).to_be_bytes());
    io.write_all(&q)?;
    io.write_all(body)?;
    let mut r = [0u8; 24];
    io.read_exact(&mut r)?;
    if &r[..4] != b"BNP2" || r[8..12] != id.to_be_bytes() || r[20..24] != [0; 4] {
        return Err(Error::Io);
    }
    Ok(r[4..8] == [0; 4])
}


/// CONTROL-only streaming extension. Negotiate once using fetch, then write
/// single raw records without a per-record response. The existing commands
/// keep their request/reply framing on the same connection.
pub const OP_STREAM_OPEN: u32 = 14;
pub const OP_STREAM_RECORD: u32 = 15;
pub const MAX_STREAM_RECORD: usize = 128;

pub fn stream_record<T: Transport>(io: &mut T, body: &[u8]) -> Result<()> {
    if body.is_empty() || body.len() > MAX_STREAM_RECORD {
        return Err(Error::Invalid);
    }
    let mut frame = [0u8; 28 + MAX_STREAM_RECORD];
    frame[..4].copy_from_slice(b"BNP2");
    frame[4..8].copy_from_slice(&OP_STREAM_RECORD.to_be_bytes());
    frame[20..24].copy_from_slice(&(body.len() as u32).to_be_bytes());
    frame[28..28 + body.len()].copy_from_slice(body);
    // One complete record; never read an application-level reply here.
    io.write_all(&frame[..28 + body.len()])
}

pub const OP_SSD_PLAN: u32 = 10;

/// "SSD1" archive[16] state u8 start u32 map_blocks u32 root_len u16 root.
pub fn plan_request(out: &mut [u8], archive: &[u8; 16], root: &[u8], state: u8, start: u32, blocks: u32) -> Option<usize> {
    let n = 31 + root.len();
    if n > MAX_PATH {
        return None;
    }
    let out = out.get_mut(..n)?;
    out[..4].copy_from_slice(b"SSD1");
    out[4..20].copy_from_slice(archive);
    out[20] = state;
    out[21..25].copy_from_slice(&start.to_be_bytes());
    out[25..29].copy_from_slice(&blocks.to_be_bytes());
    out[29..31].copy_from_slice(&(root.len() as u16).to_be_bytes());
    out[31..].copy_from_slice(root);
    Some(n)
}

/// `post` with a reply body of at most `out.len()` bytes. `Ok(None)`: refused.
pub fn fetch<T: Transport>(io: &mut T, id: u32, op: u32, body: &[u8], out: &mut [u8]) -> Result<Option<usize>> {
    if body.is_empty() || body.len() > MAX_PATH {
        return Err(Error::Invalid);
    }
    let mut q = [0u8; 28];
    q[..4].copy_from_slice(b"BNP2");
    q[4..8].copy_from_slice(&op.to_be_bytes());
    q[8..12].copy_from_slice(&id.to_be_bytes());
    q[20..24].copy_from_slice(&(body.len() as u32).to_be_bytes());
    io.write_all(&q)?;
    io.write_all(body)?;
    let mut r = [0u8; 24];
    io.read_exact(&mut r)?;
    let n = u32::from_be_bytes([r[20], r[21], r[22], r[23]]) as usize;
    if &r[..4] != b"BNP2" || r[8..12] != id.to_be_bytes() || n > out.len() {
        return Err(Error::Io);
    }
    io.read_exact(&mut out[..n])?;
    Ok((r[4..8] == [0; 4]).then_some(n))
}

/// Plan reply rows: name_len u8, name, block u32. Stops at anything malformed.
pub fn plan_entries(mut page: &[u8]) -> impl Iterator<Item = (&[u8], u32)> {
    core::iter::from_fn(move || {
        let (&n, rest) = page.split_first()?;
        let name = rest.get(..usize::from(n))?;
        let b = rest.get(usize::from(n)..usize::from(n) + 4)?;
        page = &rest[usize::from(n) + 4..];
        Some((name, u32::from_be_bytes([b[0], b[1], b[2], b[3]])))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    struct Fake { reply: [u8; 24], sent: [u8; 64], pos: usize }
    impl Transport for Fake {
        fn write_all(&mut self, b: &[u8]) -> Result<()> {
            self.sent[self.pos..self.pos+b.len()].copy_from_slice(b); self.pos += b.len(); Ok(())
        }
        fn read_exact(&mut self, b: &mut [u8]) -> Result<()> {
            if b.len() == 24 { b.copy_from_slice(&self.reply); } else { b.fill(42); } Ok(())
        }
    }
    fn fake() -> Fake {
        let mut r=[0;24]; r[..4].copy_from_slice(b"BNP2");
        r[8..12].copy_from_slice(&7u32.to_be_bytes());
        r[12..20].copy_from_slice(&(6u64<<30).to_be_bytes());
        r[20..24].copy_from_slice(&8u32.to_be_bytes());
        Fake {reply:r,sent:[0;64],pos:0}
    }
    #[test] fn exact_wire_and_high_offset() {
        let mut f=fake(); let mut b=[0;8]; let off=(5u64<<30)+17;
        assert_eq!(request(&mut f,7,3,b"a/b",off,&mut b),Ok(6u64<<30));
        assert_eq!(&f.sent[12..20],&off.to_be_bytes()); assert_eq!(&f.sent[28..31],b"a/b");
        assert_eq!(b,[42;8]);
    }
    #[test] fn scatter_only_after_verified_header() {
        let mut f=fake(); let mut a=[0;3];let mut b=[0;5];
        assert_eq!(request_into(&mut f,7,3,b"a",0,8,Some(6u64<<30),|io|{
            io.read_exact(&mut a)?;io.read_exact(&mut b)
        }),Ok(6u64<<30));
        assert_eq!(a,[42;3]);assert_eq!(b,[42;5]);
        let mut called=false;
        assert!(request_into(&mut fake(),7,3,b"a",0,8,Some(1),|_|{called=true;Ok(())}).is_err());
        assert!(!called);
    }
    #[test] fn refuses_bad_response() {
        for i in [0,7,11,23] { let mut f=fake(); f.reply[i]^=1;
            assert_eq!(request(&mut f,7,3,b"a",0,&mut [0;8]),Err(Error::Io)); }
    }
    #[test] fn path_and_bounds() {
        for p in [b"".as_slice(),b"/a",b"a/../b",b"a//b",b"a\0b"] { assert!(!valid_path(p)); }
        assert!(valid_path(b"a/b"));
        assert_eq!(request(&mut fake(),7,3,b"a",u64::MAX,&mut [0;8]),Err(Error::Invalid));
    }
}
