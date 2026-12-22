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
