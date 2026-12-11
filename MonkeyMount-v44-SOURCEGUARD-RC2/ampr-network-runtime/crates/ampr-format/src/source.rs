//! Read-at-offset access to an index file, so the readers work the same
//! over a resident image (`[u8]`) and over the runtime's file sources
//! (ampr-sys rt/index_file.rs), which read the file at offsets.
use crate::{Error, Result};

/// Longest path a reader copies out (SCE_KERNEL_PATH_MAX). Paths are read
/// into a caller buffer of this size, not borrowed from the image.
pub const PATH_BUF: usize = crate::index_key::PATH_MAX;

pub trait Source {
    /// File length in bytes.
    fn len(&self) -> u64;
    /// Copies `[at, at + out.len())` into `out`. `Truncated` past the end,
    /// `Io` when the backing file cannot be read.
    fn read_at(&self, at: u64, out: &mut [u8]) -> Result<()>;
}

impl Source for [u8] {
    fn len(&self) -> u64 {
        <[u8]>::len(self) as u64
    }
    fn read_at(&self, at: u64, out: &mut [u8]) -> Result<()> {
        let at = usize::try_from(at).map_err(|_| Error::Truncated)?;
        let end = at.checked_add(out.len()).ok_or(Error::Truncated)?;
        out.copy_from_slice(self.get(at..end).ok_or(Error::Truncated)?);
        Ok(())
    }
}

pub fn src_u16(s: &(impl Source + ?Sized), at: u64) -> Result<u16> {
    let mut b = [0; 2];
    s.read_at(at, &mut b)?;
    Ok(u16::from_le_bytes(b))
}

pub fn src_u32(s: &(impl Source + ?Sized), at: u64) -> Result<u32> {
    let mut b = [0; 4];
    s.read_at(at, &mut b)?;
    Ok(u32::from_le_bytes(b))
}

pub fn src_u64(s: &(impl Source + ?Sized), at: u64) -> Result<u64> {
    let mut b = [0; 8];
    s.read_at(at, &mut b)?;
    Ok(u64::from_le_bytes(b))
}

pub fn src_i64(s: &(impl Source + ?Sized), at: u64) -> Result<i64> {
    Ok(src_u64(s, at)? as i64)
}

/// `len` bytes at `at` copied into `buf`; `Invalid` when longer than `buf`.
pub fn src_bytes<'b>(
    s: &(impl Source + ?Sized),
    at: u64,
    len: usize,
    buf: &'b mut [u8],
) -> Result<&'b [u8]> {
    let out = buf.get_mut(..len).ok_or(Error::Invalid)?;
    s.read_at(at, out)?;
    Ok(out)
}

/// CRC-32 of `[from, to)`, streamed in 4 KiB steps (no_std threads have
/// small stacks) through one hasher, seeded like `crc32_seeded`.
pub fn src_crc32(s: &(impl Source + ?Sized), from: u64, to: u64, seed: u32) -> Result<u32> {
    let mut buf = [0u8; 4096];
    let mut crc = crc32fast::Hasher::new_with_initial(seed);
    let mut at = from;
    while at < to {
        let n = (to - at).min(buf.len() as u64) as usize;
        s.read_at(at, &mut buf[..n])?;
        crc.update(&buf[..n]);
        at += n as u64;
    }
    Ok(crc.finalize())
}

#[cfg(test)]
mod tests {
    extern crate std;
    use super::*;

    #[test]
    fn slice_source_reads_and_bounds() {
        let b: &[u8] = &[1, 0, 2, 0, 0, 0, 9];
        assert_eq!(src_u16(b, 0), Ok(1));
        assert_eq!(src_u32(b, 2), Ok(2));
        assert_eq!(src_u32(b, 4), Err(Error::Truncated));
        let mut buf = [0u8; 2];
        assert_eq!(src_bytes(b, 5, 3, &mut buf), Err(Error::Invalid));
        assert_eq!(src_crc32(b, 0, 7, 0), Ok(crate::crc32_seeded(b, 0)));
        let big: std::vec::Vec<u8> = (0..10_000u32).map(|i| (i * 7 + i / 13) as u8).collect();
        let seed = crate::crc32(b"seed");
        assert_eq!(
            src_crc32(&big[..], 3, 9_999, seed),
            Ok(crate::crc32_seeded(&big[3..9_999], seed))
        );
    }
}

/// Identity evidence for immutable replicas of an ordinary byte stream.
/// A digest is supplied by the caller after independently verifying the
/// complete source. A matching name, header, or length alone is insufficient.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ReplicaIdentity {
    pub length: u64,
    pub sha256: [u8; 32],
}

/// A positional reader admitted to a set of independently verified replicas.
/// The caller must keep the source immutable for the lifetime of this borrow.
pub struct VerifiedReplica<'a, S: Source + ?Sized> {
    source: &'a S,
    identity: ReplicaIdentity,
}

impl<'a, S: Source + ?Sized> VerifiedReplica<'a, S> {
    pub fn from_verified_identity(
        source: &'a S,
        observed: ReplicaIdentity,
        expected: ReplicaIdentity,
    ) -> Result<Self> {
        if observed != expected || source.len() != expected.length {
            return Err(Error::Invalid);
        }
        Ok(Self { source, identity: expected })
    }

    /// Fill a caller-owned window directly. On failure its contents are
    /// unspecified; the whole window must be retried or discarded.
    pub fn fill_at(&self, offset: u64, out: &mut [u8]) -> Result<()> {
        let end = offset.checked_add(out.len() as u64).ok_or(Error::OutOfRange)?;
        if end > self.identity.length || self.source.len() != self.identity.length {
            return Err(Error::OutOfRange);
        }
        self.source.read_at(offset, out)
    }
}

/// A bounded, allocation-free work distributor for already requested bytes.
/// Every available worker claims its next disjoint range, with no lane
/// quotas, rate limiter, or balancing delay. No I/O occurs in this object.
/// The owner must retain the destination and not publish a range before
/// its complete read succeeds; retries belong to that same range's owner.
pub struct WindowClaims {
    length: usize,
    max_window: usize,
    next: core::sync::atomic::AtomicUsize,
}

impl WindowClaims {
    pub fn new(length: usize, max_window: usize) -> Result<Self> {
        if max_window == 0 {
            return Err(Error::Invalid);
        }
        Ok(Self {
            length,
            max_window,
            next: core::sync::atomic::AtomicUsize::new(0),
        })
    }

    pub fn claim(&self) -> Option<core::ops::Range<usize>> {
        use core::sync::atomic::Ordering::Relaxed;
        let mut start = self.next.load(Relaxed);
        loop {
            if start == self.length {
                return None;
            }
            let end = start + (self.length - start).min(self.max_window);
            match self.next.compare_exchange_weak(start, end, Relaxed, Relaxed) {
                Ok(_) => return Some(start..end),
                Err(actual) => start = actual,
            }
        }
    }
}

#[cfg(test)]
mod replica_tests {
    extern crate std;
    use super::*;
    use std::{sync::Mutex, thread, vec, vec::Vec};

    #[test]
    fn rejects_different_identity_and_out_of_range() {
        let bytes: &[u8] = b"abcdef";
        let id = ReplicaIdentity { length: 6, sha256: [1; 32] };
        let other = ReplicaIdentity { length: 6, sha256: [2; 32] };
        assert!(VerifiedReplica::from_verified_identity(bytes, other, id).is_err());
        let reader = VerifiedReplica::from_verified_identity(bytes, id, id).unwrap();
        let mut out = [0; 3];
        assert_eq!(reader.fill_at(2, &mut out), Ok(()));
        assert_eq!(&out, b"cde");
        assert_eq!(reader.fill_at(4, &mut out), Err(Error::OutOfRange));
    }

    #[test]
    fn claims_cover_requested_bytes_once_with_no_lane_quota() {
        let plan = WindowClaims::new(100_003, 257).unwrap();
        let ranges = Mutex::new(Vec::new());
        thread::scope(|s| {
            for _ in 0..4 {
                s.spawn(|| {
                    while let Some(range) = plan.claim() {
                        ranges.lock().unwrap().push(range);
                    }
                });
            }
        });
        let mut ranges = ranges.into_inner().unwrap();
        ranges.sort_unstable_by_key(|r| r.start);
        let mut end = 0;
        for r in ranges {
            assert_eq!(r.start, end);
            assert!(r.len() <= 257);
            end = r.end;
        }
        assert_eq!(end, 100_003);
        assert!(plan.claim().is_none());
        assert!(WindowClaims::new(1, 0).is_err());
        assert!(WindowClaims::new(0, 1).unwrap().claim().is_none());
    }

    #[test]
    fn parallel_sources_fill_one_existing_buffer() {
        let input: Vec<u8> = (0..100_003usize).map(|i| (i % 251) as u8).collect();
        let id = ReplicaIdentity { length: input.len() as u64, sha256: [1; 32] };
        // The test uses the very same immutable input as all four replicas.
        let mut out = vec![0; input.len()];
        let windows = Mutex::new(out.chunks_mut(257).enumerate());
        thread::scope(|s| {
            for _ in 0..4 {
                let reader = VerifiedReplica::from_verified_identity(&input[..], id, id).unwrap();
                let windows = &windows;
                s.spawn(move || loop {
                    // The lock protects only assignment, never the source read.
                    let next = windows.lock().unwrap().next();
                    let Some((i, dst)) = next else { break };
                    reader.fill_at((i * 257) as u64, dst).unwrap();
                });
            }
        });
        drop(windows);
        assert_eq!(out, input);
    }
}
