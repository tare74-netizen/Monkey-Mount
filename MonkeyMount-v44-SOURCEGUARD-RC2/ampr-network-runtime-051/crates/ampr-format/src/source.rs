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
    if from > to {
        return Err(Error::Invalid);
    }
    if to > s.len() {
        return Err(Error::Truncated);
    }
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


/// A group of verified immutable byte streams. Each worker normally reads
/// from its own source. A failed source is excluded for the lifetime of this
/// set; the entire failed window is overwritten by another healthy source.
/// No I/O is performed under a scheduler lock. This does not cancel a
/// blocking read: every source adapter must provide finite I/O timeouts.
pub struct ReplicaSet<'a, 's, S: Source + ?Sized> {
    replicas: &'a [VerifiedReplica<'s, S>],
    identity: ReplicaIdentity,
    failed: core::sync::atomic::AtomicUsize,
}

impl<'a, 's, S: Source + ?Sized> ReplicaSet<'a, 's, S> {
    pub fn new(replicas: &'a [VerifiedReplica<'s, S>]) -> Result<Self> {
        let identity = replicas.first().ok_or(Error::Invalid)?.identity;
        if replicas.len() > usize::BITS as usize
            || replicas.iter().any(|r| r.identity != identity) {
            return Err(Error::Invalid);
        }
        Ok(Self {
            replicas,
            identity,
            failed: core::sync::atomic::AtomicUsize::new(0),
        })
    }

    pub fn failed_mask(&self) -> usize {
        self.failed.load(core::sync::atomic::Ordering::Acquire)
    }

    /// Return the successful source index. Never return partial success.
    /// The caller must discard the window if all replicas fail.
    pub fn fill_window(&self, preferred: usize, offset: u64, out: &mut [u8]) -> Result<usize> {
        use core::sync::atomic::Ordering;
        let n = self.replicas.len();
        if preferred >= n {
            return Err(Error::Invalid);
        }
        if offset.checked_add(out.len() as u64).ok_or(Error::OutOfRange)?
            > self.identity.length {
            return Err(Error::OutOfRange);
        }
        for step in 0..n {
            let i = (preferred + step) % n;
            let bit = 1usize << i;
            if self.failed.load(Ordering::Acquire) & bit != 0 {
                continue;
            }
            if self.replicas[i].fill_at(offset, out).is_ok() {
                return Ok(i);
            }
            self.failed.fetch_or(bit, Ordering::AcqRel);
        }
        Err(Error::Io)
    }
}

/// A cursor over an existing destination allocation. A short lock around
/// claim() is sufficient to let multiple workers take disjoint mutable
/// slices. The lock must be released before doing I/O. No extra data buffer.
pub struct WindowCursor<'a> {
    remaining: &'a mut [u8],
    offset: u64,
    max_window: usize,
}

impl<'a> WindowCursor<'a> {
    pub fn new(offset: u64, dst: &'a mut [u8], max_window: usize) -> Result<Self> {
        if max_window == 0 {
            return Err(Error::Invalid);
        }
        offset.checked_add(dst.len() as u64).ok_or(Error::OutOfRange)?;
        Ok(Self { remaining: dst, offset, max_window })
    }

    pub fn claim(&mut self) -> Option<Window<'a>> {
        if self.remaining.is_empty() {
            return None;
        }
        let count = self.remaining.len().min(self.max_window);
        let (bytes, rest) = core::mem::take(&mut self.remaining).split_at_mut(count);
        self.remaining = rest;
        let offset = self.offset;
        self.offset += count as u64;
        Some(Window { offset, bytes })
    }
}

/// Exclusive destination range. Consumed on completion, preventing reuse
/// of the same mutable slice while a successful result is being consumed.
pub struct Window<'a> {
    offset: u64,
    bytes: &'a mut [u8],
}

pub struct CompletedWindow<'a> {
    pub offset: u64,
    pub source: usize,
    pub bytes: &'a [u8],
}

impl<'a> Window<'a> {
    pub fn complete<S: Source + ?Sized>(
        self, sources: &ReplicaSet<'_, '_, S>, preferred: usize,
    ) -> Result<CompletedWindow<'a>> {
        let source = sources.fill_window(preferred, self.offset, self.bytes)?;
        Ok(CompletedWindow { offset: self.offset, source, bytes: self.bytes })
    }
}

#[cfg(test)]
mod multi_replica_tests {
    extern crate std;
    use super::*;
    use std::{sync::Mutex, thread, vec, vec::Vec};

    struct TestSource<'a> {
        data: &'a [u8],
        fail: bool,
    }

    impl Source for TestSource<'_> {
        fn len(&self) -> u64 { self.data.len() as u64 }
        fn read_at(&self, at: u64, out: &mut [u8]) -> Result<()> {
            if self.fail {
                // Model a failed transport after writing partial data.
                if let Some(first) = out.first_mut() { *first = 0xff; }
                return Err(Error::Io);
            }
            self.data.read_at(at, out)
        }
    }

    #[test]
    fn multisource_retry_overwrites_partial_read_and_quarantines_lane() {
        let data = b"abcdefgh";
        let bad = TestSource { data, fail: true };
        let good = TestSource { data, fail: false };
        let id = ReplicaIdentity { length: 8, sha256: [1; 32] };
        let r = [
            VerifiedReplica::from_verified_identity(&bad, id, id).unwrap(),
            VerifiedReplica::from_verified_identity(&good, id, id).unwrap(),
        ];
        let set = ReplicaSet::new(&r).unwrap();
        let mut out = [0; 8];
        assert_eq!(set.fill_window(0, 0, &mut out), Ok(1));
        assert_eq!(&out, data);
        assert_eq!(set.failed_mask(), 1);
        assert_eq!(set.fill_window(0, 2, &mut out[..2]), Ok(1));
        assert_eq!(&out[..2], b"cd");
        assert_eq!(set.fill_window(0, 8, &mut out), Err(Error::OutOfRange));
    }

    #[test]
    fn multisource_all_failed_never_publishes_and_mismatch_rejected() {
        let bad = TestSource { data: b"abcd", fail: true };
        let id = ReplicaIdentity { length: 4, sha256: [1; 32] };
        let other = ReplicaIdentity { length: 4, sha256: [2; 32] };
        let mismatch = [
            VerifiedReplica::from_verified_identity(&bad, id, id).unwrap(),
            VerifiedReplica::from_verified_identity(&bad, other, other).unwrap(),
        ];
        assert!(ReplicaSet::new(&mismatch).is_err());
        let r = [VerifiedReplica::from_verified_identity(&bad, id, id).unwrap()];
        let set = ReplicaSet::new(&r).unwrap();
        let mut out = [0; 4];
        let mut cursor = WindowCursor::new(0, &mut out, 4).unwrap();
        assert!(cursor.claim().unwrap().complete(&set, 0).is_err());
        assert_eq!(set.failed_mask(), 1);
    }

    #[test]
    fn multisource_four_workers_direct_windows_with_failure() {
        let input: Vec<u8> = (0..100_003).map(|i| (i % 251) as u8).collect();
        let id = ReplicaIdentity { length: input.len() as u64, sha256: [1; 32] };
        let sources = [
            TestSource { data: &input, fail: true },
            TestSource { data: &input, fail: false },
            TestSource { data: &input, fail: false },
            TestSource { data: &input, fail: false },
        ];
        let replicas = sources.each_ref().map(|s| VerifiedReplica::from_verified_identity(s, id, id).unwrap());
        let set = ReplicaSet::new(&replicas).unwrap();
        let mut output = vec![0; input.len()];
        let cursor = Mutex::new(WindowCursor::new(0, &mut output, 257).unwrap());
        let completed = Mutex::new(0usize);
        thread::scope(|scope| {
            for lane in 0..4 {
                let (cursor, set, completed) = (&cursor, &set, &completed);
                scope.spawn(move || loop {
                    let next = cursor.lock().unwrap().claim();
                    let Some(window) = next else { break };
                    let done = window.complete(set, lane).unwrap();
                    *completed.lock().unwrap() += done.bytes.len();
                });
            }
        });
        assert_eq!(completed.into_inner().unwrap(), input.len());
        drop(cursor);
        assert_eq!(output, input);
    }
}
