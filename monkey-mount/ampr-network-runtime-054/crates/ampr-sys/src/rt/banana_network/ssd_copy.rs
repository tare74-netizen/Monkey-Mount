//! Single-producer, single-consumer SSD copy mailbox and verified copy core.
//! No platform filesystem calls or DATA-reader dependencies.

use ampr_format::{crc32_seeded, Error, Result};
use core::sync::atomic::{
    AtomicBool, AtomicU32, AtomicU64, Ordering,
};

const IDLE: u32 = 0;
const QUEUED: u32 = 1;
const RUNNING: u32 = 2;
const DONE: u32 = 3;
const FAILED: u32 = 4;

pub(crate) const BLOCK_BYTES: u32 = 256 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct CopyJob {
    pub volume: u16,
    pub block: u32,
    pub slot: u32,
    pub target_mib: u32,
}

impl CopyJob {
    fn valid(self) -> bool {
        self.block < 1 << 24
            && (1..=16384).contains(&self.target_mib)
            && self.slot < self.target_mib * 4
    }
}

pub(crate) struct CopyMailbox {
    phase: AtomicU32,
    ready: AtomicBool,
    row: AtomicU64,
    slot: AtomicU32,
    target: AtomicU32,
    deadline: AtomicU64,
}

impl CopyMailbox {
    pub(crate) const fn new() -> Self {
        Self {
            phase: AtomicU32::new(IDLE),
            ready: AtomicBool::new(false),
            row: AtomicU64::new(0),
            slot: AtomicU32::new(0),
            target: AtomicU32::new(0),
            deadline: AtomicU64::new(0),
        }
    }

    pub(crate) fn set_ready(&self, ready: bool) {
        self.ready.store(ready, Ordering::Release);
    }

    pub(crate) fn ready(&self) -> bool {
        self.ready.load(Ordering::Acquire)
    }

    pub(crate) fn idle(&self) -> bool {
        self.phase.load(Ordering::Acquire) == IDLE
    }

    pub(crate) fn active(&self) -> bool {
        matches!(
            self.phase.load(Ordering::Acquire),
            QUEUED | RUNNING
        )
    }

    /// CONTROL is the only producer.
    pub(crate) fn submit(
        &self,
        job: CopyJob,
        deadline: u64,
    ) -> bool {
        if !self.ready()
            || !self.idle()
            || !job.valid()
            || deadline == 0
        {
            return false;
        }

        self.row.store(
            (u64::from(job.volume) << 32) | u64::from(job.block),
            Ordering::Relaxed,
        );

        self.slot.store(job.slot, Ordering::Relaxed);
        self.target.store(job.target_mib, Ordering::Relaxed);
        self.deadline.store(deadline, Ordering::Relaxed);

        self.phase.store(QUEUED, Ordering::Release);

        true
    }

    /// The physical copy worker is the only consumer.
    pub(crate) fn take(&self) -> Option<CopyJob> {
        self.phase.compare_exchange(
            QUEUED, RUNNING,
            Ordering::AcqRel,
            Ordering::Acquire,
        ).ok()?;

        let row = self.row.load(Ordering::Relaxed);

        Some(CopyJob {
            volume: (row >> 32) as u16,
            block: row as u32,
            slot: self.slot.load(Ordering::Relaxed),
            target_mib: self.target.load(Ordering::Relaxed),
        })
    }

    pub(crate) fn allowed(&self, now: u64) -> bool {
        let deadline = self.deadline.load(Ordering::Acquire);

        self.active() && now != 0 && now < deadline
    }

    /// A cancelled job cannot be revived by a late network response.
    pub(crate) fn renew(&self, deadline: u64) -> bool {
        if deadline == 0 || !self.active() {
            return false;
        }

        self.deadline.fetch_update(
            Ordering::AcqRel,
            Ordering::Acquire,
            |old| (old != 0).then_some(deadline),
        ).is_ok()
    }

    pub(crate) fn cancel(&self) {
        self.deadline.store(0, Ordering::Release);
    }

    pub(crate) fn finish(&self, success: bool) -> bool {
        self.phase.compare_exchange(
            RUNNING,
            if success { DONE } else { FAILED },
            Ordering::Release,
            Ordering::Relaxed,
        ).is_ok()
    }

    /// Result remains pending until CONTROL consumes it.
    pub(crate) fn take_result(&self) -> Option<bool> {
        let phase = self.phase.load(Ordering::Acquire);

        if !matches!(phase, DONE | FAILED) {
            return None;
        }

        self.phase.compare_exchange(
            phase, IDLE,
            Ordering::AcqRel,
            Ordering::Acquire,
        ).ok()?;

        Some(phase == DONE)
    }
}

/// Actual platform adapter implements these operations.
/// Offsets are relative to one packed source block and its destination slot.
pub(crate) trait CopyIo {
    fn read_source(&mut self, offset: u64, out: &mut [u8]) -> Result<()>;
    fn write_data(&mut self, offset: u64, data: &[u8]) -> Result<()>;
    fn sync_data(&mut self) -> Result<()>;
    fn read_data(&mut self, offset: u64, out: &mut [u8]) -> Result<()>;
    fn commit(&mut self, length: u32, crc: u32) -> Result<()>;
}

/// Writes, syncs and reads back the data before publishing a record.
/// A cancellation before the commit boundary never publishes the block.
///
/// Commit itself must finish atomically with respect to map publication:
/// it cannot abandon an already durable record halfway through publication.
pub(crate) fn copy_verified(
    io: &mut impl CopyIo,
    length: u32,
    chunk: &mut [u8],
    allowed: impl Fn() -> bool,
) -> Result<()> {
    if length == 0
        || length > BLOCK_BYTES
        || chunk.is_empty()
        || !allowed()
    {
        return Err(Error::Invalid);
    }

    let length = u64::from(length);
    let mut at = 0u64;
    let mut crc = 0u32;

    while at < length {
        if !allowed() {
            return Err(Error::Io);
        }

        let n = (length - at).min(chunk.len() as u64) as usize;
        let part = &mut chunk[..n];

        io.read_source(at, part)?;

        if !allowed() {
            return Err(Error::Io);
        }

        crc = crc32_seeded(part, crc);

        io.write_data(at, part)?;

        at += n as u64;
    }

    if !allowed() {
        return Err(Error::Io);
    }

    io.sync_data()?;

    let mut check = 0u32;
    at = 0;

    while at < length {
        if !allowed() {
            return Err(Error::Io);
        }

        let n = (length - at).min(chunk.len() as u64) as usize;
        let part = &mut chunk[..n];

        io.read_data(at, part)?;

        check = crc32_seeded(part, check);

        at += n as u64;
    }

    if check != crc {
        return Err(Error::Checksum);
    }

    if !allowed() {
        return Err(Error::Io);
    }

    io.commit(length as u32, crc)
}

/// Contiguous miss spans preserve USB vectored grouping around SSD hits.
pub(crate) fn miss_end(hits: &[bool], start: usize) -> usize {
    let mut end = start;

    while end < hits.len() && !hits[end] {
        end += 1;
    }

    end
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::cell::Cell;

    struct Fake {
        source: [u8; 16],
        disk: [u8; 16],
        synced: bool,
        corrupt: bool,
        committed: Option<(u32, u32)>,
    }

    impl Fake {
        fn new() -> Self {
            Self {
                source: *b"0123456789abcdef",
                disk: [0; 16],
                synced: false,
                corrupt: false,
                committed: None,
            }
        }
    }

    impl CopyIo for Fake {
        fn read_source(
            &mut self, offset: u64, out: &mut [u8],
        ) -> Result<()> {
            let at = offset as usize;
            out.copy_from_slice(&self.source[at..at + out.len()]);
            Ok(())
        }

        fn write_data(
            &mut self, offset: u64, data: &[u8],
        ) -> Result<()> {
            let at = offset as usize;
            self.disk[at..at + data.len()].copy_from_slice(data);
            Ok(())
        }

        fn sync_data(&mut self) -> Result<()> {
            self.synced = true;
            Ok(())
        }

        fn read_data(
            &mut self, offset: u64, out: &mut [u8],
        ) -> Result<()> {
            assert!(self.synced);

            let at = offset as usize;

            out.copy_from_slice(&self.disk[at..at + out.len()]);

            if self.corrupt {
                out[0] ^= 1;
            }

            Ok(())
        }

        fn commit(&mut self, length: u32, crc: u32) -> Result<()> {
            assert!(self.synced);

            self.committed = Some((length, crc));

            Ok(())
        }
    }

    #[test]
    fn verified_copy_publishes_only_after_sync_and_readback() {
        let mut io = Fake::new();

        copy_verified(
            &mut io, 16, &mut [0; 4], || true,
        ).unwrap();

        assert_eq!(io.source, io.disk);

        assert_eq!(
            io.committed,
            Some((16, crc32_seeded(&io.source, 0)))
        );
    }

    #[test]
    fn verified_copy_rejects_corrupted_readback() {
        let mut io = Fake::new();

        io.corrupt = true;

        assert_eq!(
            copy_verified(
                &mut io, 16, &mut [0; 4], || true,
            ),
            Err(Error::Checksum)
        );

        assert!(io.committed.is_none());
    }

    #[test]
    fn verified_copy_cancellation_prevents_publication() {
        for limit in 0..15 {
            let mut io = Fake::new();
            let checks = Cell::new(0);

            let result = copy_verified(
                &mut io,
                16,
                &mut [0; 4],
                || {
                    let n = checks.get();
                    checks.set(n + 1);
                    n < limit
                },
            );

            if result.is_err() {
                assert!(io.committed.is_none());
            }
        }
    }

    #[test]
    fn copy_mailbox_cannot_revive_cancelled_job() {
        let mailbox = CopyMailbox::new();

        let job = CopyJob {
            volume: 1,
            block: 2,
            slot: 3,
            target_mib: 8,
        };

        assert!(!mailbox.submit(job, 100));

        mailbox.set_ready(true);

        assert!(mailbox.submit(job, 100));
        assert!(!mailbox.submit(job, 100));

        assert_eq!(mailbox.take(), Some(job));
        assert!(mailbox.take().is_none());

        assert!(mailbox.allowed(99));
        assert!(!mailbox.allowed(100));

        assert!(mailbox.renew(200));

        mailbox.cancel();

        assert!(!mailbox.renew(300));
        assert!(!mailbox.allowed(1));

        assert!(mailbox.finish(false));
        assert!(!mailbox.idle());

        assert_eq!(mailbox.take_result(), Some(false));
        assert!(mailbox.idle());
        assert!(mailbox.take_result().is_none());
    }

    #[test]
    fn copy_mailbox_rejects_out_of_budget_slot() {
        let mailbox = CopyMailbox::new();

        mailbox.set_ready(true);

        assert!(!mailbox.submit(
            CopyJob {
                volume: 0,
                block: 1,
                slot: 4,
                target_mib: 1,
            },
            100,
        ));

        assert!(mailbox.idle());
    }

    #[test]
    fn mixed_cache_hits_preserve_contiguous_usb_runs() {
        let hits = [false, false, true, false, true, false, false];

        assert_eq!(miss_end(&hits, 0), 2);
        assert_eq!(miss_end(&hits, 2), 2);
        assert_eq!(miss_end(&hits, 3), 4);
        assert_eq!(miss_end(&hits, 5), 7);

        assert_eq!(miss_end(&[false; 8], 0), 8);
    }
}
