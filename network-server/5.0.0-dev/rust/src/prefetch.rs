// SPDX-License-Identifier: GPL-3.0-or-later

use crate::cache::BLOCK_BYTES;
use crate::catalogue::Row;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, SyncSender, TrySendError};

const BLOCK: u64 = BLOCK_BYTES as u64;
const MIB: u64 = 1024 * 1024;

#[derive(Debug, Clone)]
pub struct PrefetchJob {
    pub row: Row,
    pub offset: u64,
    pub blocks: u32,
}

#[derive(Debug, Clone, Copy, Default)]
pub struct PrefetchStats {
    pub queued: u64,
    pub dropped: u64,
}

#[derive(Default)]
pub struct SequentialState {
    revision: String,
    next_offset: u64,
    streak: u32,
}

impl SequentialState {
    pub fn reset(&mut self) {
        self.revision.clear();
        self.next_offset = 0;
        self.streak = 0;
    }

    pub fn observe(&mut self, revision: &str, offset: u64, length: u64) -> u32 {
        if length == 0 {
            self.reset();
            return 0;
        }

        if self.revision == revision && self.next_offset == offset {
            self.streak = self.streak.saturating_add(1);
        } else {
            self.streak = 0;
            self.revision.clear();
            self.revision.push_str(revision);
        }

        self.next_offset = offset.saturating_add(length);

        self.streak
    }
}

pub fn prefetch_blocks(configured_mib: u32, cache_budget: u64, adaptive: bool, streak: u32) -> u32 {
    if streak == 0 {
        return 0;
    }

    let configured = u64::from(configured_mib.min(64)) * MIB;

    let limit = configured.min(cache_budget / 4);

    let blocks = (limit / BLOCK) as u32;

    if !adaptive {
        return blocks;
    }

    match streak {
        1 => blocks.min(2),
        2 => blocks.min(8),
        _ => blocks,
    }
}

pub fn plan(row: &Row, offset: u64, length: u64, blocks: u32) -> Option<PrefetchJob> {
    if length == 0 || blocks == 0 {
        return None;
    }

    let end = offset.checked_add(length)?;

    if end >= row.size {
        return None;
    }

    let start = end.div_ceil(BLOCK).checked_mul(BLOCK)?;

    if start >= row.size {
        return None;
    }

    let remaining = (row.size - start).div_ceil(BLOCK);

    let blocks = u64::from(blocks).min(remaining) as u32;

    Some(PrefetchJob {
        row: row.clone(),
        offset: start,
        blocks,
    })
}

pub struct PrefetchQueue {
    sender: SyncSender<PrefetchJob>,
    queued: AtomicU64,
    dropped: AtomicU64,
}

impl PrefetchQueue {
    pub fn new() -> (Self, Receiver<PrefetchJob>) {
        let (sender, receiver) = mpsc::sync_channel(2);

        (
            Self {
                sender,
                queued: AtomicU64::new(0),
                dropped: AtomicU64::new(0),
            },
            receiver,
        )
    }

    pub fn submit(&self, job: PrefetchJob) -> bool {
        match self.sender.try_send(job) {
            Ok(()) => {
                self.queued.fetch_add(1, Ordering::Relaxed);

                true
            }

            Err(TrySendError::Full(_)) | Err(TrySendError::Disconnected(_)) => {
                self.dropped.fetch_add(1, Ordering::Relaxed);

                false
            }
        }
    }

    pub fn stats(&self) -> PrefetchStats {
        PrefetchStats {
            queued: self.queued.load(Ordering::Relaxed),
            dropped: self.dropped.load(Ordering::Relaxed),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn row(size: u64) -> Row {
        Row {
            path: "fixture.pak".into(),
            size,
            suffix: ".pak".into(),
            revision: "fixture".into(),
            root: PathBuf::new(),
            rel: "fixture.pak".into(),
        }
    }

    #[test]
    fn adaptive_growth() {
        assert_eq!(prefetch_blocks(8, 128 * MIB, true, 0), 0);
        assert_eq!(prefetch_blocks(8, 128 * MIB, true, 1), 2);
        assert_eq!(prefetch_blocks(8, 128 * MIB, true, 2), 8);
        assert_eq!(prefetch_blocks(8, 128 * MIB, true, 3), 32);
    }

    #[test]
    fn respects_cache_budget() {
        assert_eq!(prefetch_blocks(64, 4 * MIB, false, 3), 4);
        assert_eq!(prefetch_blocks(8, 0, true, 3), 0);
        assert_eq!(prefetch_blocks(0, 128 * MIB, true, 3), 0);
    }

    #[test]
    fn sequential_detection() {
        let mut s = SequentialState::default();

        assert_eq!(s.observe("a", 0, BLOCK), 0);
        assert_eq!(s.observe("a", BLOCK, BLOCK), 1);
        assert_eq!(s.observe("a", 2 * BLOCK, BLOCK), 2);

        assert_eq!(s.observe("a", 9 * BLOCK, BLOCK), 0);
        assert_eq!(s.observe("b", 10 * BLOCK, BLOCK), 0);
    }

    #[test]
    fn aligned_prefetch() {
        let r = row(10 * BLOCK);

        let job = plan(&r, 100, BLOCK, 4).unwrap();

        assert_eq!(job.offset, 2 * BLOCK);
        assert_eq!(job.blocks, 4);
    }

    #[test]
    fn stops_at_eof() {
        let r = row(3 * BLOCK + 100);

        let job = plan(&r, 0, 2 * BLOCK, 32).unwrap();

        assert_eq!(job.offset, 2 * BLOCK);
        assert_eq!(job.blocks, 2);

        assert!(plan(&r, 3 * BLOCK, 100, 8).is_none());
    }

    #[test]
    fn queue_never_waits_for_space() {
        let (q, receiver) = PrefetchQueue::new();

        let r = row(16 * BLOCK);

        let job = plan(&r, 0, BLOCK, 2).unwrap();

        assert!(q.submit(job.clone()));
        assert!(q.submit(job.clone()));
        assert!(!q.submit(job.clone()));

        assert_eq!(q.stats().queued, 2);
        assert_eq!(q.stats().dropped, 1);

        receiver.try_recv().unwrap();

        assert!(q.submit(job));
    }

    #[test]
    fn disconnected_worker() {
        let (q, receiver) = PrefetchQueue::new();

        drop(receiver);

        let job = plan(&row(16 * BLOCK), 0, BLOCK, 2).unwrap();

        assert!(!q.submit(job));
        assert_eq!(q.stats().dropped, 1);
    }
}
