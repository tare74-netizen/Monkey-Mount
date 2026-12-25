use std::collections::BTreeMap;

pub const MAX_BODY: usize = 4096;
pub const MAX_EVENTS: usize = 64;
pub const MAX_NAME: usize = 32;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    Lan,
    Usb,
    Ssd,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Event {
    pub end_us: u64,
    pub offset: u64,
    pub length: u32,
    pub latency_us: u32,
    pub volume: u16,
    pub source: Source,
    pub ok: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Meter {
    pub usb_bytes: u64,
    pub lan_bytes: u64,
    pub reads: u64,
    pub micros: u64,
    pub peak_us: u64,
    pub slow_reads: u64,
    pub errors: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Batch {
    pub archive: [u8; 16],
    pub session: u64,
    pub dropped: u64,
    pub root: Vec<u8>,
    pub volumes: BTreeMap<u16, Vec<u8>>,
    pub events: Vec<Event>,
    pub meter: Option<Meter>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DecodeError {
    Size,
    Magic,
    Truncated,
    Count,
    Name,
    DuplicateVolume,
    UnknownVolume,
    Source,
    Flag,
    Range,
    Trailing,
}

struct Input<'a> {
    remaining: &'a [u8],
}

impl<'a> Input<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8], DecodeError> {
        if n > self.remaining.len() {
            return Err(DecodeError::Truncated);
        }

        let (head, tail) = self.remaining.split_at(n);
        self.remaining = tail;

        Ok(head)
    }

    fn array<const N: usize>(&mut self) -> Result<[u8; N], DecodeError> {
        self.take(N)?.try_into().map_err(|_| DecodeError::Truncated)
    }

    fn u8(&mut self) -> Result<u8, DecodeError> {
        Ok(self.array::<1>()?[0])
    }

    fn u16(&mut self) -> Result<u16, DecodeError> {
        Ok(u16::from_be_bytes(self.array()?))
    }

    fn u32(&mut self) -> Result<u32, DecodeError> {
        Ok(u32::from_be_bytes(self.array()?))
    }

    fn u64(&mut self) -> Result<u64, DecodeError> {
        Ok(u64::from_be_bytes(self.array()?))
    }
}

pub fn decode(body: &[u8]) -> Result<Batch, DecodeError> {
    if body.len() < 41 || body.len() > MAX_BODY {
        return Err(DecodeError::Size);
    }

    let mut input = Input { remaining: body };

    let deep = match input.take(4)? {
        b"MTL1" => false,
        b"MTL2" => true,
        _ => return Err(DecodeError::Magic),
    };

    let archive = input.array::<16>()?;
    let session = input.u64()?;
    let dropped = input.u64()?;

    let root_len = usize::from(input.u16()?);
    let count = usize::from(input.u16()?);

    if count > MAX_EVENTS {
        return Err(DecodeError::Count);
    }

    let root = input.take(root_len)?.to_vec();

    let volume_count = usize::from(input.u8()?);

    if volume_count > count {
        return Err(DecodeError::Count);
    }

    let mut volumes = BTreeMap::new();

    for _ in 0..volume_count {
        let id = input.u16()?;
        let n = usize::from(input.u8()?);

        if n > MAX_NAME {
            return Err(DecodeError::Name);
        }

        let name = input.take(n)?.to_vec();

        if volumes.insert(id, name).is_some() {
            return Err(DecodeError::DuplicateVolume);
        }
    }

    let mut events = Vec::with_capacity(count);

    for _ in 0..count {
        let end_us = input.u64()?;
        let offset = input.u64()?;
        let length = input.u32()?;
        let latency_us = input.u32()?;
        let volume = input.u16()?;

        if !volumes.contains_key(&volume) {
            return Err(DecodeError::UnknownVolume);
        }

        let source = match input.u8()? {
            1 => Source::Lan,
            2 => Source::Usb,
            3 => Source::Ssd,
            _ => return Err(DecodeError::Source),
        };

        let ok = match input.u8()? {
            0 => false,
            1 => true,
            _ => return Err(DecodeError::Flag),
        };

        if offset.checked_add(u64::from(length)).is_none() {
            return Err(DecodeError::Range);
        }

        events.push(Event {
            end_us,
            offset,
            length,
            latency_us,
            volume,
            source,
            ok,
        });
    }

    let meter = if deep {
        Some(Meter {
            usb_bytes: input.u64()?,
            lan_bytes: input.u64()?,
            reads: input.u64()?,
            micros: input.u64()?,
            peak_us: input.u64()?,
            slow_reads: input.u64()?,
            errors: input.u64()?,
        })
    } else {
        None
    };

    if !input.remaining.is_empty() {
        return Err(DecodeError::Trailing);
    }

    Ok(Batch {
        archive,
        session,
        dropped,
        root,
        volumes,
        events,
        meter,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture(deep: bool) -> Vec<u8> {
        let mut b = Vec::new();

        b.extend_from_slice(if deep { b"MTL2" } else { b"MTL1" });

        b.extend_from_slice(&[42; 16]);
        b.extend_from_slice(&123u64.to_be_bytes());
        b.extend_from_slice(&7u64.to_be_bytes());

        b.extend_from_slice(&4u16.to_be_bytes());
        b.extend_from_slice(&1u16.to_be_bytes());
        b.extend_from_slice(b"root");

        b.push(1);
        b.extend_from_slice(&9u16.to_be_bytes());
        b.push(8);
        b.extend_from_slice(b"data.pak");

        b.extend_from_slice(&5000u64.to_be_bytes());
        b.extend_from_slice(&262144u64.to_be_bytes());
        b.extend_from_slice(&262144u32.to_be_bytes());
        b.extend_from_slice(&200u32.to_be_bytes());
        b.extend_from_slice(&9u16.to_be_bytes());
        b.extend_from_slice(&[2, 1]);

        if deep {
            for n in 1..=7u64 {
                b.extend_from_slice(&n.to_be_bytes());
            }
        }

        b
    }

    #[test]
    fn decodes_mtl1() {
        let b = decode(&fixture(false)).unwrap();

        assert_eq!(b.archive, [42; 16]);
        assert_eq!(b.session, 123);
        assert_eq!(b.dropped, 7);
        assert_eq!(b.root, b"root");
        assert_eq!(b.volumes[&9], b"data.pak");
        assert_eq!(b.events.len(), 1);
        assert_eq!(b.events[0].offset, 262144);
        assert_eq!(b.events[0].length, 262144);
        assert_eq!(b.events[0].latency_us, 200);
        assert_eq!(b.events[0].source, Source::Usb);
        assert!(b.events[0].ok);
        assert!(b.meter.is_none());
    }

    #[test]
    fn decodes_mtl2() {
        let b = decode(&fixture(true)).unwrap();

        assert_eq!(
            b.meter.unwrap(),
            Meter {
                usb_bytes: 1,
                lan_bytes: 2,
                reads: 3,
                micros: 4,
                peak_us: 5,
                slow_reads: 6,
                errors: 7,
            }
        );
    }

    #[test]
    fn rejects_every_truncated_prefix() {
        for deep in [false, true] {
            let b = fixture(deep);

            for n in 0..b.len() {
                assert!(decode(&b[..n]).is_err());
            }
        }
    }

    #[test]
    fn rejects_trailing_bytes() {
        for deep in [false, true] {
            let mut b = fixture(deep);
            b.push(0);

            assert_eq!(decode(&b), Err(DecodeError::Trailing));
        }
    }

    #[test]
    fn rejects_invalid_magic() {
        let mut b = fixture(false);
        b[3] = b'9';

        assert_eq!(decode(&b), Err(DecodeError::Magic));
    }

    #[test]
    fn rejects_oversized_body() {
        assert_eq!(decode(&vec![0; MAX_BODY + 1]), Err(DecodeError::Size));
    }

    #[test]
    fn rejects_excessive_event_count() {
        let mut b = fixture(false);
        b[38..40].copy_from_slice(&65u16.to_be_bytes());

        assert_eq!(decode(&b), Err(DecodeError::Count));
    }

    #[test]
    fn rejects_unknown_volume() {
        let mut b = fixture(false);
        let n = b.len();

        b[n - 4..n - 2].copy_from_slice(&10u16.to_be_bytes());

        assert_eq!(decode(&b), Err(DecodeError::UnknownVolume));
    }

    #[test]
    fn rejects_invalid_source() {
        let mut b = fixture(false);
        let n = b.len();

        b[n - 2] = 4;

        assert_eq!(decode(&b), Err(DecodeError::Source));
    }

    #[test]
    fn rejects_invalid_success_flag() {
        let mut b = fixture(false);
        let n = b.len();

        b[n - 1] = 2;

        assert_eq!(decode(&b), Err(DecodeError::Flag));
    }

    #[test]
    fn rejects_offset_overflow() {
        let mut b = fixture(false);
        let n = b.len();

        b[n - 20..n - 12].copy_from_slice(&u64::MAX.to_be_bytes());

        assert_eq!(decode(&b), Err(DecodeError::Range));
    }

    #[test]
    fn rejects_excessive_name_length() {
        let mut b = fixture(false);
        b[47] = 33;

        assert_eq!(decode(&b), Err(DecodeError::Name));
    }

    #[test]
    fn rejects_duplicate_volume() {
        let mut b = fixture(false);

        b[38..40].copy_from_slice(&2u16.to_be_bytes());
        b[44] = 2;

        let duplicate = b[45..56].to_vec();
        b.splice(56..56, duplicate);

        assert_eq!(decode(&b), Err(DecodeError::DuplicateVolume));
    }

    #[test]
    fn accepts_empty_batch() {
        let mut b = fixture(false);
        b.truncate(45);
        b[38..40].copy_from_slice(&0u16.to_be_bytes());
        b[44] = 0;

        let batch = decode(&b).unwrap();

        assert!(batch.events.is_empty());
        assert!(batch.volumes.is_empty());
    }
}
