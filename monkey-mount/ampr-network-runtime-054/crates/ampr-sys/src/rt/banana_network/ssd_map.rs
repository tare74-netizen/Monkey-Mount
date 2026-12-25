//! In-memory block map of the SSD assist file. Insert-only: a published slot is
//! never moved or overwritten, so readers need no lock and no old map can die
//! under them. One builder thread inserts.
use core::sync::atomic::{AtomicU32, AtomicU64, Ordering};

pub(crate) const BLOCK: u64 = 256 * 1024;
pub(crate) const MAX_SLOTS: u32 = 65536; // 16 GiB
const TABLE: usize = 1 << 17;
const SLOT_BITS: u32 = 20;
pub(crate) const HEADER: usize = 24; // "BSSD0001" + archive id
pub(crate) const RECORD: usize = 16;

/// Record `n` of the map file describes slot `n` of the data file.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) struct Record {
    pub volume: u16,
    pub block: u32,
    pub length: u32,
    pub crc: u32,
}
impl Record {
    pub(crate) fn encode(&self) -> [u8; RECORD] {
        let mut b = [0; RECORD];
        b[..2].copy_from_slice(&self.volume.to_le_bytes());
        b[4..8].copy_from_slice(&self.block.to_le_bytes());
        b[8..12].copy_from_slice(&self.length.to_le_bytes());
        b[12..].copy_from_slice(&self.crc.to_le_bytes());
        b
    }
    pub(crate) fn decode(b: &[u8; RECORD]) -> Option<Self> {
        let word = |i: usize| u32::from_le_bytes([b[i], b[i + 1], b[i + 2], b[i + 3]]);
        let r = Self { volume: u16::from_le_bytes([b[0], b[1]]), block: word(4), length: word(8), crc: word(12) };
        (b[2] == 0 && b[3] == 0 && r.block < 1 << 24 && r.length > 0 && u64::from(r.length) <= BLOCK).then_some(r)
    }
}

pub(crate) struct Map {
    table: [AtomicU64; TABLE],
    lengths: [AtomicU32; MAX_SLOTS as usize],
    count: AtomicU32,
}

fn key(volume: u16, block: u32) -> u64 {
    ((u64::from(volume) << 24) | u64::from(block)) + 1
}
fn home(key: u64) -> usize {
    (key.wrapping_mul(0x9e37_79b9_7f4a_7c15) >> 47) as usize % TABLE
}

impl Map {
    pub(crate) const fn new() -> Self {
        Self {
            table: [const { AtomicU64::new(0) }; TABLE],
            lengths: [const { AtomicU32::new(0) }; MAX_SLOTS as usize],
            count: AtomicU32::new(0),
        }
    }
    pub(crate) fn count(&self) -> u32 {
        self.count.load(Ordering::Acquire)
    }
    /// `(slot, stored length)`.
    pub(crate) fn get(&self, volume: u16, block: u32) -> Option<(u32, u32)> {
        let want = key(volume, block);
        let mut at = home(want);
        // At most half full, so an empty entry ends every probe.
        loop {
            let e = self.table[at].load(Ordering::Acquire);
            if e == 0 {
                return None;
            }
            if e >> SLOT_BITS == want {
                let slot = (e & ((1 << SLOT_BITS) - 1)) as u32;
                return Some((slot, self.lengths[slot as usize].load(Ordering::Relaxed)));
            }
            at = (at + 1) % TABLE;
        }
    }
    /// Publishes the next slot. False when full. Single writer.
    pub(crate) fn push(&self, r: &Record) -> bool {
        let slot = self.count.load(Ordering::Relaxed);
        if slot >= MAX_SLOTS {
            return false;
        }
        if self.get(r.volume, r.block).is_none() {
            let want = key(r.volume, r.block);
            let mut at = home(want);
            while self.table[at].load(Ordering::Relaxed) != 0 {
                at = (at + 1) % TABLE;
            }
            self.lengths[slot as usize].store(r.length, Ordering::Relaxed);
            self.table[at].store((want << SLOT_BITS) | u64::from(slot), Ordering::Release);
        }
        self.count.store(slot + 1, Ordering::Release);
        true
    }
    /// Splits a read into SSD pieces `(data file offset, length)`. False, with
    /// nothing to rely on, unless every byte is stored.
    pub(crate) fn pieces(&self, volume: u16, mut offset: u64, mut length: usize, each: &mut dyn FnMut(u64, usize) -> bool) -> bool {
        if length == 0 {
            return false;
        }
        while length > 0 {
            let Ok(block) = u32::try_from(offset / BLOCK) else { return false };
            let within = offset % BLOCK;
            let Some((slot, stored)) = self.get(volume, block) else { return false };
            let take = (BLOCK - within).min(length as u64) as usize;
            if within + take as u64 > u64::from(stored) || !each(u64::from(slot) * BLOCK + within, take) {
                return false;
            }
            offset += take as u64;
            length -= take;
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    extern crate std;
    use std::{boxed::Box, vec::Vec};

    fn rec(volume: u16, block: u32, length: u32) -> Record {
        Record { volume, block, length, crc: 7 }
    }
    fn pieces(m: &Map, v: u16, o: u64, n: usize) -> Option<Vec<(u64, usize)>> {
        let mut out = Vec::new();
        m.pieces(v, o, n, &mut |a, b| {
            out.push((a, b));
            true
        })
        .then_some(out)
    }

    #[test]
    fn record_round_trip_and_rejects_garbage() {
        let r = rec(3, 9, 100);
        assert_eq!(Record::decode(&r.encode()), Some(r));
        assert_eq!(Record::decode(&[0; RECORD]), None);
        assert_eq!(Record::decode(&[0xff; RECORD]), None);
    }

    #[test]
    fn serves_only_fully_stored_ranges() {
        let m = Box::new(Map::new());
        assert!(m.push(&rec(1, 5, BLOCK as u32)));
        assert!(m.push(&rec(1, 4, BLOCK as u32)));
        assert!(m.push(&rec(1, 6, 100)));
        assert_eq!(pieces(&m, 1, 5 * BLOCK - 10, 30), Some(std::vec![(2 * BLOCK - 10, 10), (0, 20)]));
        assert_eq!(pieces(&m, 1, 6 * BLOCK, 100), Some(std::vec![(2 * BLOCK, 100)]));
        assert_eq!(pieces(&m, 1, 6 * BLOCK, 101), None);
        assert_eq!(pieces(&m, 1, 3 * BLOCK, 1), None);
        assert_eq!(pieces(&m, 2, 5 * BLOCK, 1), None);
    }

    #[test]
    fn fills_to_capacity() {
        let m = Box::new(Map::new());
        for i in 0..MAX_SLOTS {
            assert!(m.push(&rec((i % 7) as u16, i, 1)));
        }
        assert!(!m.push(&rec(0, MAX_SLOTS, 1)));
        for i in 0..MAX_SLOTS {
            assert_eq!(m.get((i % 7) as u16, i), Some((i, 1)));
        }
    }
}
