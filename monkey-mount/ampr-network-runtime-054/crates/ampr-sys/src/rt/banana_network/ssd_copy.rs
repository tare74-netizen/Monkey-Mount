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
            && (1..=40960).contains(&self.target_mib)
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


/// Client-side reservation for one immutable, missing-block build plan.
/// The server chooses all rows. Local published map growth is authoritative.
pub(crate) struct PreparedBuild {
    pub ticket: u64,
    pub total: u32,
    pub base: u32,
    pub target: u32,
    pub deadline: u64,
    pub cancelled: bool,
    start: u32,
    count: u32,
    rows: [u8; ampr_format::control_wire::BUILD_PAGE_ROWS
        * ampr_format::control_wire::BUILD_ROW_BYTES],
    pending: Option<u32>,
}

impl PreparedBuild {
    fn lease(
        sent: u64,
        now: u64,
        ms: u32,
    ) -> Option<u64> {
        use ampr_format::control_wire::MAX_LEASE_MS;

        if sent == 0
            || now < sent
            || ms == 0
            || ms > MAX_LEASE_MS
        {
            return None;
        }

        let end = sent.checked_add(u64::from(ms) * 1_000_000)?;

        (now < end).then_some(end)
    }

    pub(crate) fn begin(
        reply: &ampr_format::control_wire::BuildReply<'_>,
        used: u32,
        target: u32,
        sent: u64,
        now: u64,
    ) -> Option<Self> {
        use ampr_format::control_wire::*;

        if !reply.valid()
            || reply.action != BUILD_BEGIN
            || reply.base_used != used
            || reply.target_mib != target
        {
            return None;
        }

        Some(Self {
            ticket: reply.ticket,
            total: reply.total,
            base: used,
            target,
            deadline: Self::lease(sent, now, reply.lease_ms)?,
            cancelled: false,
            start: 0,
            count: 0,
            rows: [0; BUILD_PAGE_ROWS * BUILD_ROW_BYTES],
            pending: None,
        })
    }

    pub(crate) fn live(&self, now: u64) -> bool {
        !self.cancelled && now != 0 && now < self.deadline
    }

    pub(crate) fn cancel(&mut self) {
        self.cancelled = true;
    }

    pub(crate) fn matches(
        &self,
        reply: &ampr_format::control_wire::BuildReply<'_>,
        action: u8,
    ) -> bool {
        reply.valid()
            && reply.action == action
            && reply.ticket == self.ticket
            && reply.total == self.total
            && reply.base_used == self.base
            && reply.target_mib == self.target
    }

    pub(crate) fn progress(&self, used: u32) -> Option<u32> {
        let added = used.checked_sub(self.base)?;
        (added <= self.total).then_some(added)
    }

    pub(crate) fn renew(
        &mut self,
        reply: &ampr_format::control_wire::BuildReply<'_>,
        sent: u64,
        now: u64,
    ) -> bool {
        use ampr_format::control_wire::BUILD_RENEW;

        if !self.live(now) || !self.matches(reply, BUILD_RENEW) {
            return false;
        }

        let Some(deadline) = Self::lease(sent, now, reply.lease_ms)
        else {
            return false;
        };

        self.deadline = deadline;
        true
    }

    pub(crate) fn want_page(&self, used: u32) -> Option<u32> {
        let at = self.progress(used)?;

        if self.pending.is_some() || at == self.total {
            return None;
        }

        if at >= self.start && at < self.start + self.count {
            return None;
        }

        Some(at)
    }

    pub(crate) fn page(
        &mut self,
        reply: &ampr_format::control_wire::BuildReply<'_>,
        requested: u32,
        sent: u64,
        now: u64,
    ) -> bool {
        use ampr_format::control_wire::*;

        if !self.live(now)
            || !self.matches(reply, BUILD_PAGE)
            || self.pending.is_some()
            || reply.start != requested
        {
            return false;
        }

        let Some(deadline) = Self::lease(sent, now, reply.lease_ms)
        else {
            return false;
        };

        // A PAGE response never extends a reservation.
        self.deadline = self.deadline.min(deadline);

        self.start = reply.start;
        self.count = (reply.rows.len() / BUILD_ROW_BYTES) as u32;

        self.rows[..reply.rows.len()].copy_from_slice(reply.rows);
        true
    }

    pub(crate) fn job(&self, used: u32, now: u64) -> Option<CopyJob> {
        use ampr_format::control_wire::*;

        if !self.live(now) || self.pending.is_some() {
            return None;
        }

        let at = self.progress(used)?;

        if at >= self.total {
            return None;
        }

        let row = at.checked_sub(self.start)?;

        if row >= self.count {
            return None;
        }

        let offset = row as usize * BUILD_ROW_BYTES;

        let (volume, block) = decode_build_row(
            &self.rows[offset..offset + BUILD_ROW_BYTES]
        )?;

        Some(CopyJob {
            volume,
            block,
            slot: used,
            target_mib: self.target,
        })
    }

    pub(crate) fn submitted(&mut self, job: CopyJob) {
        self.pending = Some(job.slot);
    }

    pub(crate) fn completed(
        &mut self,
        success: bool,
        used: Option<u32>,
    ) -> bool {
        let expected = self.pending.take()
            .and_then(|slot| slot.checked_add(1));

        let verified = success
            && expected.is_some()
            && used == expected
            && used.and_then(|n| self.progress(n)).is_some();

        if !verified {
            self.cancel();
        }

        verified
    }

    pub(crate) fn complete(&self, used: u32) -> bool {
        self.pending.is_none()
            && self.progress(used) == Some(self.total)
    }
}

#[cfg(test)]
mod prepared_client_tests {
    use super::*;
    use ampr_format::control_wire::*;

    const SENT: u64 = 1_000_000_000;

    fn grant() -> BuildReply<'static> {
        BuildReply {
            action: BUILD_BEGIN,
            ticket: 17,
            total: 3,
            base_used: 7,
            target_mib: 64,
            lease_ms: 10_000,
            start: 0,
            rows: &[],
        }
    }

    fn state() -> PreparedBuild {
        PreparedBuild::begin(
            &grant(), 7, 64, SENT, SENT + 1
        ).unwrap()
    }

    #[test]
    fn prepared_begin_rejects_wrong_published_base() {
        assert!(PreparedBuild::begin(
            &grant(), 6, 64, SENT, SENT + 1
        ).is_none());

        assert!(PreparedBuild::begin(
            &grant(), 7, 128, SENT, SENT + 1
        ).is_none());

        assert!(PreparedBuild::begin(
            &grant(), 7, 64, SENT, SENT + 10_000_000_000
        ).is_none());
    }

    #[test]
    fn prepared_progress_is_actual_map_growth() {
        let build = state();

        assert_eq!(build.progress(6), None);
        assert_eq!(build.progress(7), Some(0));
        assert_eq!(build.progress(9), Some(2));
        assert_eq!(build.progress(10), Some(3));
        assert_eq!(build.progress(11), None);
        assert!(build.complete(10));
    }

    #[test]
    fn prepared_page_drives_exact_slots_and_blocks() {
        let mut build = state();

        let rows = [
            0, 3, 0, 0, 0, 0, 0, 51,
            0, 5, 0, 0, 0, 0, 0, 22,
        ];

        let mut page = grant();
        page.action = BUILD_PAGE;
        page.rows = &rows;

        assert_eq!(build.want_page(7), Some(0));

        assert!(build.page(
            &page, 0, SENT, SENT + 1
        ));

        let first = build.job(7, SENT + 2).unwrap();
        assert_eq!((first.volume, first.block, first.slot), (3, 51, 7));

        build.submitted(first);
        assert!(build.job(7, SENT + 3).is_none());

        assert!(build.completed(true, Some(8)));

        let second = build.job(8, SENT + 4).unwrap();
        assert_eq!((second.volume, second.block, second.slot), (5, 22, 8));

        build.submitted(second);
        assert!(build.completed(true, Some(9)));
        assert_eq!(build.want_page(9), Some(2));
    }

    #[test]
    fn prepared_page_rejects_wrong_ticket_and_index() {
        let mut build = state();

        let rows = [0, 3, 0, 0, 0, 0, 0, 51];

        let mut page = grant();
        page.action = BUILD_PAGE;
        page.rows = &rows;
        page.ticket += 1;

        assert!(!build.page(
            &page, 0, SENT, SENT + 1
        ));

        page.ticket = grant().ticket;

        assert!(!build.page(
            &page, 1, SENT, SENT + 1
        ));

        assert!(build.job(7, SENT + 2).is_none());
    }

    #[test]
    fn prepared_failed_copy_cannot_advance_plan() {
        let mut build = state();

        build.submitted(CopyJob {
            volume: 0,
            block: 1,
            slot: 7,
            target_mib: 64,
        });

        assert!(!build.completed(true, Some(7)));
        assert!(build.cancelled);
        assert!(!build.live(SENT + 2));
    }

    #[test]
    fn prepared_cancelled_or_expired_lease_cannot_revive() {
        let mut reply = grant();
        reply.action = BUILD_RENEW;

        let mut build = state();

        assert!(build.renew(
            &reply, SENT + 1_000_000, SENT + 2_000_000
        ));

        build.cancel();

        assert!(!build.renew(
            &reply, SENT + 3_000_000, SENT + 4_000_000
        ));

        let mut expired = state();

        assert!(!expired.renew(
            &reply,
            SENT + 9_000_000_000,
            SENT + 10_000_000_000,
        ));
    }
}
