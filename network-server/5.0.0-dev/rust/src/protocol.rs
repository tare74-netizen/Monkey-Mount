// SPDX-License-Identifier: GPL-3.0-or-later

use std::io::{self, Read, Write};

pub const MAGIC: &[u8; 4] = b"BNP2";
pub const DEFAULT_PORT: u16 = 18773;
pub const DASHBOARD_PORT: u16 = 18774;
pub const REQUEST_SIZE: usize = 28;
pub const RESPONSE_SIZE: usize = 24;
pub const BLOCK_SIZE: usize = 256 * 1024;
pub const MAX_PAYLOAD: usize = 4 * 1024 * 1024;
pub const MAX_PATH: usize = 4096;

pub const OP_CATALOG: u32 = 1;
pub const OP_STAT: u32 = 2;
pub const OP_READ: u32 = 3;
pub const OP_STATS: u32 = 4;
pub const OP_MIRROR_READ: u32 = 5;
pub const OP_MIRROR_PLAN: u32 = 6;
pub const MIRROR_HINT_BIT: u64 = 1 << 63;
pub const MAX_MIRROR_PLAN: usize = 64;

pub const OP_PACKAGES: u32 = 7;
pub const OP_PACKAGE_READ: u32 = 8;
pub const OP_TELEMETRY: u32 = 9;
pub const OP_SSD_PLAN: u32 = 10;
// Settings only; never a DATA operation.
pub const OP_SSD_SETTINGS: u32 = 16;
pub const OP_ENGINE_SETTINGS: u32 = 17;
pub use crate::control_wire::{OP_CONTROL_SYNC, OP_SSD_INVENTORY, OP_SSD_BUILD};

pub const STATUS_OK: u32 = 0;
pub const STATUS_NOT_FOUND: u32 = 2;
pub const STATUS_INVALID: u32 = 3;
pub const STATUS_OVERFLOW: u32 = 4;
pub const STATUS_IO: u32 = 5;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Request {
    pub op: u32,
    pub id: u32,
    pub offset: u64,
    pub length: u32,
    pub payload: Vec<u8>,
}

fn invalid() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "Invalid BNP2 frame")
}

impl Request {
    pub fn read_from<R: Read>(r: &mut R) -> io::Result<Self> {
        let mut h = [0u8; REQUEST_SIZE];
        r.read_exact(&mut h)?;

        if &h[..4] != MAGIC {
            return Err(invalid());
        }

        let op = u32::from_be_bytes(h[4..8].try_into().unwrap());
        let id = u32::from_be_bytes(h[8..12].try_into().unwrap());
        let offset = u64::from_be_bytes(h[12..20].try_into().unwrap());
        let np = u32::from_be_bytes(h[20..24].try_into().unwrap());
        let length = u32::from_be_bytes(h[24..28].try_into().unwrap());

        if np as usize > MAX_PATH || length as usize > MAX_PAYLOAD {
            return Err(invalid());
        }

        let mut payload = vec![0u8; np as usize];
        r.read_exact(&mut payload)?;

        Ok(Self {
            op,
            id,
            offset,
            length,
            payload,
        })
    }

    pub fn is_control(&self) -> bool {
        matches!(self.op, OP_TELEMETRY | OP_SSD_PLAN | OP_CONTROL_SYNC | OP_SSD_INVENTORY | OP_SSD_BUILD | OP_SSD_SETTINGS | OP_ENGINE_SETTINGS | crate::control_stream::OP_STREAM_OPEN | crate::control_stream::OP_STREAM_RECORD)
    }
}

pub fn write_response<W: Write>(
    w: &mut W,
    status: u32,
    id: u32,
    value: u64,
    payload: &[u8],
) -> io::Result<()> {
    if payload.len() > MAX_PAYLOAD {
        return Err(invalid());
    }

    let mut h = [0u8; RESPONSE_SIZE];

    h[..4].copy_from_slice(MAGIC);
    h[4..8].copy_from_slice(&status.to_be_bytes());
    h[8..12].copy_from_slice(&id.to_be_bytes());
    h[12..20].copy_from_slice(&value.to_be_bytes());
    h[20..24].copy_from_slice(&(payload.len() as u32).to_be_bytes());

    w.write_all(&h)?;
    w.write_all(payload)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    fn frame(op: u32, np: u32, n: u32) -> Vec<u8> {
        let mut b = Vec::new();
        b.extend_from_slice(MAGIC);
        b.extend_from_slice(&op.to_be_bytes());
        b.extend_from_slice(&42u32.to_be_bytes());
        b.extend_from_slice(&123u64.to_be_bytes());
        b.extend_from_slice(&np.to_be_bytes());
        b.extend_from_slice(&n.to_be_bytes());
        b
    }

    #[test]
    fn legacy_read() {
        let mut b = frame(OP_READ, 3, 4096);
        b.extend_from_slice(b"abc");
        let r = Request::read_from(&mut Cursor::new(b)).unwrap();
        assert_eq!(r.op, OP_READ);
        assert_eq!(r.id, 42);
        assert_eq!(r.offset, 123);
        assert_eq!(r.length, 4096);
        assert_eq!(r.payload, b"abc");
        assert!(!r.is_control());
    }

    #[test]
    fn control_operations() {
        for op in [OP_TELEMETRY, OP_SSD_PLAN, OP_CONTROL_SYNC, OP_SSD_INVENTORY, OP_SSD_BUILD, OP_SSD_SETTINGS, OP_ENGINE_SETTINGS] {
            let r = Request::read_from(&mut Cursor::new(frame(op, 0, 0))).unwrap();
            assert!(r.is_control());
        }
    }

    #[test]
    fn reject_oversized_path() {
        assert!(Request::read_from(&mut Cursor::new(frame(OP_READ, 4097, 0))).is_err());
    }

    #[test]
    fn reject_oversized_read() {
        assert!(
            Request::read_from(&mut Cursor::new(frame(OP_READ, 0, MAX_PAYLOAD as u32 + 1)))
                .is_err()
        );
    }

    #[test]
    fn reject_bad_magic() {
        let mut b = frame(OP_READ, 0, 0);
        b[0] = 0;
        assert!(Request::read_from(&mut Cursor::new(b)).is_err());
    }

    #[test]
    fn response_layout() {
        let mut b = Vec::new();
        write_response(&mut b, STATUS_OK, 42, 123, b"abc").unwrap();

        assert_eq!(b.len(), 27);
        assert_eq!(&b[..4], b"BNP2");
        assert_eq!(&b[4..8], &0u32.to_be_bytes());
        assert_eq!(&b[8..12], &42u32.to_be_bytes());
        assert_eq!(&b[12..20], &123u64.to_be_bytes());
        assert_eq!(&b[20..24], &3u32.to_be_bytes());
        assert_eq!(&b[24..], b"abc");
    }
}

#[cfg(test)]
mod mirror_tests {
    use super::*;

    #[test]
    fn mirror_wire_values() {
        assert_eq!(OP_MIRROR_READ, 5);
        assert_eq!(OP_MIRROR_PLAN, 6);
        assert_eq!(MIRROR_HINT_BIT, 0x8000000000000000);
        assert_eq!(MAX_MIRROR_PLAN, 64);
    }

    #[test]
    fn mirror_response_preserves_size() {
        let size = 123456789u64;
        let mut response = Vec::new();

        write_response(&mut response, STATUS_OK, 1, size | MIRROR_HINT_BIT, b"test").unwrap();

        let value = u64::from_be_bytes(response[12..20].try_into().unwrap());

        assert_eq!(value & !MIRROR_HINT_BIT, size);
        assert_ne!(value & MIRROR_HINT_BIT, 0);
    }
}
