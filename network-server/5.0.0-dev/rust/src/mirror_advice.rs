// SPDX-License-Identifier: GPL-3.0-or-later

use crate::protocol::BLOCK_SIZE;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};

pub const HISTORY_SLOTS: usize = 8192;

#[derive(Default)]
struct Entry {
    revision: String,
    offset: u64,
    length: u32,
    count: u8,
}

pub struct MirrorAdvisor {
    entries: Mutex<Vec<Entry>>,
    restored: AtomicU64,
}

impl Default for MirrorAdvisor {
    fn default() -> Self {
        Self::new()
    }
}

impl MirrorAdvisor {
    pub fn new() -> Self {
        Self {
            entries: Mutex::new((0..HISTORY_SLOTS).map(|_| Entry::default()).collect()),
            restored: AtomicU64::new(0),
        }
    }

    fn valid(revision: &str, length: u32) -> bool {
        !revision.is_empty() && revision.len() <= 256 && length > 0 && length as usize <= BLOCK_SIZE
    }

    fn slot(revision: &str, offset: u64, length: u32) -> usize {
        let mut h = 14695981039346656037u64;

        for b in revision.bytes() {
            h = (h ^ u64::from(b)).wrapping_mul(1099511628211);
        }

        h = (h ^ offset).wrapping_mul(1099511628211);

        h = (h ^ u64::from(length)).wrapping_mul(1099511628211);

        h ^= h >> 33;

        h = h.wrapping_mul(0xff51afd7ed558ccd);

        h ^= h >> 33;

        (h % HISTORY_SLOTS as u64) as usize
    }

    fn update(&self, revision: &str, offset: u64, length: u32, restore: bool) -> bool {
        let slot = Self::slot(revision, offset, length);

        let mut entries = self.entries.lock().unwrap();

        let e = &mut entries[slot];

        let same = e.revision == revision && e.offset == offset && e.length == length;

        if restore {
            if e.count != 0 && !same {
                return false;
            }

            if e.count < 2 {
                *e = Entry {
                    revision: revision.to_owned(),
                    offset,
                    length,
                    count: 2,
                };

                self.restored.fetch_add(1, Ordering::Relaxed);
            }

            return true;
        }

        if !same {
            *e = Entry {
                revision: revision.to_owned(),
                offset,
                length,
                count: 1,
            };
        } else {
            e.count = e.count.saturating_add(1);
        }

        e.count >= 2
    }

    pub fn observe(&self, revision: &str, offset: u64, length: u32, pressure: bool) -> bool {
        if !Self::valid(revision, length) {
            return false;
        }

        self.update(revision, offset, length, false) && pressure
    }

    pub fn restore_range(
        &self,
        revision: &str,
        offset: u64,
        length: u32,
        file_size: u64,
        count: u8,
    ) -> bool {
        if !Self::valid(revision, length)
            || count < 2
            || offset >= file_size
            || u64::from(length) > file_size - offset
        {
            return false;
        }

        self.update(revision, offset, length, true)
    }

    pub fn restored(&self) -> u64 {
        self.restored.load(Ordering::Relaxed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn legacy_admission() {
        let a = MirrorAdvisor::new();

        assert!(!a.observe("revision-a", 64, 1024, true));
        assert!(!a.observe("revision-a", 64, 1024, false));
        assert!(a.observe("revision-a", 64, 1024, true));

        assert!(!a.observe("revision-b", 64, 1024, true));
        assert!(!a.observe("revision-a", 65, 1024, true));
        assert!(!a.observe("revision-a", 64, 1025, true));
    }

    #[test]
    fn invalid_ranges() {
        let a = MirrorAdvisor::new();

        assert!(!a.observe("", 0, 128, true));
        assert!(!a.observe("r", 0, 0, true));
        assert!(!a.observe("r", 0, 262145, true));
        assert!(!a.observe(&"x".repeat(257), 0, 128, true));
    }

    #[test]
    fn pressure_is_required() {
        let a = MirrorAdvisor::new();

        for _ in 0..10 {
            assert!(!a.observe("r", 64, 128, false));
        }

        assert!(a.observe("r", 64, 128, true));
    }

    #[test]
    fn restored_range() {
        let a = MirrorAdvisor::new();

        assert!(a.restore_range("r", 64, 128, 4096, 2));
        assert_eq!(a.restored(), 1);

        assert!(a.observe("r", 64, 128, true));

        assert!(a.restore_range("r", 64, 128, 4096, 3));
        assert_eq!(a.restored(), 1);
    }

    #[test]
    fn restore_rejects_invalid_history() {
        let a = MirrorAdvisor::new();

        assert!(!a.restore_range("r", 64, 128, 100, 2));
        assert!(!a.restore_range("r", 64, 128, 4096, 1));
        assert!(!a.restore_range("r", 4096, 128, 4096, 2));

        assert_eq!(a.restored(), 0);
    }

    #[test]
    fn restore_preserves_live_collision() {
        let a = MirrorAdvisor::new();

        let target = MirrorAdvisor::slot("live", 0, 128);

        let other = (1..1000000u64)
            .find(|&offset| MirrorAdvisor::slot("other", offset, 128) == target)
            .unwrap();

        assert!(!a.observe("live", 0, 128, true));

        assert!(!a.restore_range("other", other, 128, 2000000, 2));

        assert!(a.observe("live", 0, 128, true));
        assert_eq!(a.restored(), 0);
    }

    #[test]
    fn concurrent_observations() {
        let a = MirrorAdvisor::new();

        std::thread::scope(|scope| {
            for _ in 0..64 {
                let a = &a;

                scope.spawn(move || {
                    a.observe("r", 42, 128, true);
                });
            }
        });

        assert!(a.observe("r", 42, 128, true));
    }

    #[test]
    fn bounded_saturating_history() {
        let a = MirrorAdvisor::new();

        for _ in 0..1000 {
            a.observe("r", 64, 128, true);
        }

        let entries = a.entries.lock().unwrap();

        assert_eq!(entries.len(), HISTORY_SLOTS);

        let slot = MirrorAdvisor::slot("r", 64, 128);

        assert_eq!(entries[slot].count, 255);
    }
}
