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
pub(crate) const INVENTORY_PAGE_ROWS: usize = 240;

/// Structurally recovered append-only prefix.
/// This does not claim that cached payload CRCs were re-measured.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Recovery {
    pub records: u32,
    pub meta_bytes: u64,
    pub data_bytes: u64,
}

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
    /// Clear a failed startup recovery before DATA becomes visible.
    /// Never call this while readers can access the map.
    pub(crate) fn clear_unpublished(&self) {
        for entry in &self.table {
            entry.store(0, Ordering::Relaxed);
        }
        for length in &self.lengths {
            length.store(0, Ordering::Relaxed);
        }
        self.count.store(0, Ordering::Release);
    }

    /// Recover only a contiguous, structurally valid record prefix.
    ///
    /// An actual metadata read error aborts recovery. Invalid or incomplete
    /// trailing records are excluded. Payload contents are not rehashed.
    pub(crate) fn recover_prefix(
        &self,
        meta_bytes: u64,
        data_bytes: u64,
        mut read: impl FnMut(u64, &mut [u8]) -> bool,
        mut volume_size: impl FnMut(u16) -> Option<u64>,
    ) -> Option<Recovery> {
        if self.count() != 0 || meta_bytes < HEADER as u64 {
            return None;
        }

        let available = ((meta_bytes - HEADER as u64) / RECORD as u64)
            .min(u64::from(MAX_SLOTS));

        let mut end = 0u64;
        let mut raw = [0u8; RECORD];

        for slot in 0..available {
            let at = HEADER as u64 + slot * RECORD as u64;

            if !read(at, &mut raw) {
                self.clear_unpublished();
                return None;
            }

            let Some(record) = Record::decode(&raw) else {
                break;
            };

            let Some(size) = volume_size(record.volume) else {
                break;
            };

            let start = u64::from(record.block) * BLOCK;

            let Some(remaining) = size.checked_sub(start) else {
                break;
            };

            let expected = remaining.min(BLOCK);

            if expected == 0 || expected != u64::from(record.length) {
                break;
            }

            let next_end = slot * BLOCK + expected;

            if next_end > data_bytes || !self.push(&record) {
                break;
            }

            end = next_end;
        }

        let records = self.count();

        Some(Recovery {
            records,
            meta_bytes: HEADER as u64
                + u64::from(records) * RECORD as u64,
            data_bytes: end,
        })
    }

    /// Export only a published append-only prefix. A later append does not
    /// invalidate an earlier prefix. No packed payload bytes are copied.
    ///
    /// This is a local metadata inventory, not a new payload CRC check.
    pub(crate) fn export_page(
        &self,
        start: u32,
        total: u32,
        out: &mut [u8],
        mut read: impl FnMut(u64, &mut [u8]) -> bool,
    ) -> Option<usize> {
        if total > self.count()
            || start > total
            || out.len() % RECORD != 0
            || out.len() > INVENTORY_PAGE_ROWS * RECORD
        {
            return None;
        }

        let rows = ((total - start) as usize).min(out.len() / RECORD);
        let bytes = rows * RECORD;

        if bytes == 0 {
            return Some(0);
        }

        let offset = HEADER as u64 + u64::from(start) * RECORD as u64;

        if !read(offset, &mut out[..bytes]) {
            return None;
        }

        for (i, raw) in out[..bytes].chunks_exact(RECORD).enumerate() {
            let record = Record::decode(raw.try_into().ok()?)?;

            if self.get(record.volume, record.block)
                != Some((start + i as u32, record.length))
            {
                return None;
            }
        }

        Some(bytes)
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
        if slot >= MAX_SLOTS
            || r.block >= 1 << 24
            || r.length == 0
            || u64::from(r.length) > BLOCK
            || self.get(r.volume, r.block).is_some()
        {
            return false;
        }

        let want = key(r.volume, r.block);
        let mut at = home(want);

        while self.table[at].load(Ordering::Relaxed) != 0 {
            at = (at + 1) % TABLE;
        }

        self.lengths[slot as usize].store(r.length, Ordering::Relaxed);
        self.table[at].store(
            (want << SLOT_BITS) | u64::from(slot),
            Ordering::Release,
        );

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
    fn duplicate_does_not_consume_a_slot() {
        let map = Box::new(Map::new());

        assert!(map.push(&rec(1, 2, 32)));
        assert!(!map.push(&rec(1, 2, 32)));
        assert_eq!(map.count(), 1);
        assert!(map.push(&rec(1, 3, 32)));
        assert_eq!(map.get(1, 3), Some((1, 32)));
    }

    fn metadata(records: &[Record]) -> Vec<u8> {
        let mut bytes = std::vec![0; HEADER];
        for record in records {
            bytes.extend_from_slice(&record.encode());
        }
        bytes
    }

    fn read_meta(bytes: &[u8], at: u64, out: &mut [u8]) -> bool {
        let at = at as usize;

        let Some(src) = bytes.get(at..at + out.len()) else {
            return false;
        };

        out.copy_from_slice(src);
        true
    }

    #[test]
    fn recovery_accepts_only_complete_geometry() {
        let map = Box::new(Map::new());

        let mut bytes = metadata(&[
            rec(0, 0, BLOCK as u32),
            rec(0, 1, 17),
            rec(0, 2, 10),
        ]);

        bytes.extend_from_slice(&[0xAA; 3]);

        let recovered = map.recover_prefix(
            bytes.len() as u64,
            3 * BLOCK,
            |at, out| read_meta(&bytes, at, out),
            |v| (v == 0).then_some(BLOCK + 17),
        ).unwrap();

        assert_eq!(recovered.records, 2);
        assert_eq!(recovered.meta_bytes, (HEADER + 2 * RECORD) as u64);
        assert_eq!(recovered.data_bytes, BLOCK + 17);
        assert_eq!(map.get(0, 2), None);
    }

    #[test]
    fn recovery_rejects_missing_payload_and_duplicate_tail() {
        let map = Box::new(Map::new());

        let bytes = metadata(&[
            rec(0, 0, BLOCK as u32),
            rec(0, 1, BLOCK as u32),
            rec(0, 0, BLOCK as u32),
        ]);

        let result = map.recover_prefix(
            bytes.len() as u64,
            BLOCK,
            |at, out| read_meta(&bytes, at, out),
            |_| Some(3 * BLOCK),
        ).unwrap();

        assert_eq!(result.records, 1);
        assert_eq!(result.data_bytes, BLOCK);

        map.clear_unpublished();

        let result = map.recover_prefix(
            bytes.len() as u64,
            3 * BLOCK,
            |at, out| read_meta(&bytes, at, out),
            |_| Some(3 * BLOCK),
        ).unwrap();

        assert_eq!(result.records, 2);
        assert_eq!(map.count(), 2);
    }

    #[test]
    fn recovery_aborts_on_metadata_io_error() {
        let map = Box::new(Map::new());

        let bytes = metadata(&[
            rec(0, 0, BLOCK as u32),
            rec(0, 1, BLOCK as u32),
        ]);

        let result = map.recover_prefix(
            bytes.len() as u64,
            2 * BLOCK,
            |at, out| {
                at == HEADER as u64 && read_meta(&bytes, at, out)
            },
            |_| Some(2 * BLOCK),
        );

        assert!(result.is_none());
        assert_eq!(map.count(), 0);
        assert_eq!(map.get(0, 0), None);
    }

    #[test]
    fn inventory_exports_stable_published_prefix() {
        let map = Box::new(Map::new());

        let a = rec(0, 1, 32);
        let b = rec(1, 2, 64);
        let c = rec(2, 3, 128);

        assert!(map.push(&a));
        assert!(map.push(&b));

        let snapshot = map.count();

        assert!(map.push(&c));

        let bytes = metadata(&[a, b, c]);
        let mut out = [0u8; 2 * RECORD];

        assert_eq!(
            map.export_page(
                0, snapshot, &mut out,
                |at, dst| read_meta(&bytes, at, dst),
            ),
            Some(2 * RECORD)
        );

        assert_eq!(&out[..RECORD], &a.encode());
        assert_eq!(&out[RECORD..], &b.encode());

        assert_eq!(
            map.export_page(
                snapshot, snapshot, &mut out,
                |_, _| panic!("unexpected I/O"),
            ),
            Some(0)
        );
    }

    #[test]
    fn inventory_rejects_unpublished_or_mismatched_metadata() {
        let map = Box::new(Map::new());

        assert!(map.push(&rec(0, 1, 32)));

        let mut out = [0u8; RECORD];

        assert_eq!(
            map.export_page(
                0, 2, &mut out,
                |_, _| panic!("unexpected I/O"),
            ),
            None
        );

        let wrong = metadata(&[rec(0, 2, 32)]);

        assert_eq!(
            map.export_page(
                0, 1, &mut out,
                |at, dst| read_meta(&wrong, at, dst),
            ),
            None
        );

        assert_eq!(
            map.export_page(0, 1, &mut out, |_, _| false),
            None
        );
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
