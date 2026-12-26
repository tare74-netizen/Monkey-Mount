// SPDX-License-Identifier: GPL-3.0-or-later

use crate::config::TelemetryMode;
use crate::telemetry_decode::{Batch, Source};
use std::collections::BTreeMap;

pub const BLOCK_BYTES: u64 = 256 * 1024;
pub const DEFAULT_BLOCKS: usize = 65536;
pub const MAX_BLOCKS: usize = 262144;
pub const MAX_BLOCKS_PER_EVENT: u64 = 256;

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct BlockKey {
    pub archive: [u8; 16],
    pub root: Vec<u8>,
    pub volume: Vec<u8>,
    pub block: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BlockStats {
    pub hits: u64,
    pub bytes: u64,
    pub lan_hits: u64,
    pub usb_hits: u64,
    pub ssd_hits: u64,
    pub latency_samples: u64,
    pub latency_sum_us: u64,
    pub latency_peak_us: u64,
}

impl BlockStats {
    pub fn average_latency_us(&self) -> Option<u64> {
        self.latency_sum_us.checked_div(self.latency_samples)
    }
}

#[derive(Debug, Clone, Default)]
pub struct LearningStats {
    pub batches: u64,
    pub successful_events: u64,
    pub failed_events: u64,
    pub invalid_events: u64,
    pub observed_bytes: u64,
    pub rejected_blocks: u64,
}

pub struct BlockLearning {
    blocks: BTreeMap<BlockKey, BlockStats>,
    capacity: usize,
    stats: LearningStats,
}

impl Default for BlockLearning {
    fn default() -> Self {
        Self::new(DEFAULT_BLOCKS)
    }
}

impl BlockLearning {
    pub fn new(capacity: usize) -> Self {
        Self {
            blocks: BTreeMap::new(),
            capacity: capacity.clamp(1, MAX_BLOCKS),
            stats: LearningStats::default(),
        }
    }

    pub fn len(&self) -> usize {
        self.blocks.len()
    }

    pub fn is_empty(&self) -> bool {
        self.blocks.is_empty()
    }

    pub fn stats(&self) -> &LearningStats {
        &self.stats
    }

    pub fn blocks(&self) -> &BTreeMap<BlockKey, BlockStats> {
        &self.blocks
    }

    pub fn observe(&mut self, mode: TelemetryMode, batch: &Batch) {
        if !mode.enabled() {
            return;
        }

        self.stats.batches = self.stats.batches.saturating_add(1);

        for event in &batch.events {
            if !event.ok {
                self.stats.failed_events = self.stats.failed_events.saturating_add(1);
                continue;
            }

            let Some(name) = batch.volumes.get(&event.volume) else {
                self.stats.invalid_events = self.stats.invalid_events.saturating_add(1);
                continue;
            };

            let Some(end) = event.offset.checked_add(u64::from(event.length)) else {
                self.stats.invalid_events = self.stats.invalid_events.saturating_add(1);
                continue;
            };

            if event.length == 0 || name.is_empty() {
                self.stats.invalid_events = self.stats.invalid_events.saturating_add(1);
                continue;
            }

            let first = event.offset / BLOCK_BYTES;
            let last = (end - 1) / BLOCK_BYTES;

            if last - first + 1 > MAX_BLOCKS_PER_EVENT {
                self.stats.invalid_events = self.stats.invalid_events.saturating_add(1);
                continue;
            }

            self.stats.successful_events = self.stats.successful_events.saturating_add(1);

            self.stats.observed_bytes = self
                .stats
                .observed_bytes
                .saturating_add(u64::from(event.length));

            for block in first..=last {
                let key = BlockKey {
                    archive: batch.archive,
                    root: batch.root.clone(),
                    volume: name.clone(),
                    block,
                };

                if self.blocks.len() >= self.capacity && !self.blocks.contains_key(&key) {
                    self.stats.rejected_blocks = self.stats.rejected_blocks.saturating_add(1);
                    continue;
                }

                let start = block * BLOCK_BYTES;
                let block_end = start.saturating_add(BLOCK_BYTES);

                let bytes = end.min(block_end) - event.offset.max(start);

                let row = self.blocks.entry(key).or_default();

                row.hits = row.hits.saturating_add(1);
                row.bytes = row.bytes.saturating_add(bytes);

                match event.source {
                    Source::Lan => {
                        row.lan_hits = row.lan_hits.saturating_add(1);
                    }
                    Source::Usb => {
                        row.usb_hits = row.usb_hits.saturating_add(1);
                    }
                    Source::Ssd => {
                        row.ssd_hits = row.ssd_hits.saturating_add(1);
                    }
                }

                if mode.deep() {
                    let latency = u64::from(event.latency_us);

                    row.latency_samples = row.latency_samples.saturating_add(1);

                    row.latency_sum_us = row.latency_sum_us.saturating_add(latency);

                    row.latency_peak_us = row.latency_peak_us.max(latency);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::telemetry_decode::Event;

    fn batch(offset: u64, length: u32) -> Batch {
        Batch {
            archive: [42; 16],
            session: 1,
            dropped: 0,
            root: b"fixture".to_vec(),
            volumes: BTreeMap::from([(1, b"data.pak".to_vec())]),
            events: vec![Event {
                end_us: 1000,
                offset,
                length,
                latency_us: 200,
                volume: 1,
                source: Source::Usb,
                ok: true,
                timing: None,
            }],
            meter: None,
            data_wait: None,
        }
    }

    #[test]
    fn off_collects_nothing() {
        let mut engine = BlockLearning::default();
        engine.observe(TelemetryMode::Off, &batch(0, 100));

        assert!(engine.is_empty());
        assert_eq!(engine.stats().batches, 0);
    }

    #[test]
    fn learn_counts_exact_block() {
        let mut engine = BlockLearning::default();
        engine.observe(TelemetryMode::Learn, &batch(0, BLOCK_BYTES as u32));

        let row = engine.blocks().values().next().unwrap();

        assert_eq!(engine.len(), 1);
        assert_eq!(row.hits, 1);
        assert_eq!(row.bytes, BLOCK_BYTES);
        assert_eq!(row.usb_hits, 1);
        assert_eq!(row.latency_samples, 0);
    }

    #[test]
    fn crossing_boundary_counts_exact_bytes() {
        let mut engine = BlockLearning::default();

        engine.observe(TelemetryMode::Learn, &batch(BLOCK_BYTES - 100, 300));

        let rows: Vec<_> = engine.blocks().values().collect();

        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].bytes, 100);
        assert_eq!(rows[1].bytes, 200);
        assert_eq!(engine.stats().observed_bytes, 300);
    }

    #[test]
    fn repeated_reads_accumulate() {
        let mut engine = BlockLearning::default();

        for _ in 0..10 {
            engine.observe(TelemetryMode::Learn, &batch(0, 100));
        }

        let row = engine.blocks().values().next().unwrap();

        assert_eq!(row.hits, 10);
        assert_eq!(row.bytes, 1000);
    }

    #[test]
    fn source_counters_are_independent() {
        let mut engine = BlockLearning::default();

        for source in [Source::Lan, Source::Usb, Source::Ssd] {
            let mut b = batch(0, 100);
            b.events[0].source = source;
            engine.observe(TelemetryMode::Learn, &b);
        }

        let row = engine.blocks().values().next().unwrap();

        assert_eq!(row.hits, 3);
        assert_eq!(row.lan_hits, 1);
        assert_eq!(row.usb_hits, 1);
        assert_eq!(row.ssd_hits, 1);
    }

    #[test]
    fn deep_collects_latency() {
        let mut engine = BlockLearning::default();

        let mut b = batch(0, 100);
        engine.observe(TelemetryMode::DeepLearn, &b);

        b.events[0].latency_us = 400;
        engine.observe(TelemetryMode::DeepLearn, &b);

        let row = engine.blocks().values().next().unwrap();

        assert_eq!(row.latency_samples, 2);
        assert_eq!(row.latency_sum_us, 600);
        assert_eq!(row.latency_peak_us, 400);
        assert_eq!(row.average_latency_us(), Some(300));
    }

    #[test]
    fn failed_reads_do_not_increase_hits() {
        let mut engine = BlockLearning::default();
        let mut b = batch(0, 100);

        b.events[0].ok = false;
        engine.observe(TelemetryMode::DeepLearn, &b);

        assert!(engine.is_empty());
        assert_eq!(engine.stats().failed_events, 1);
    }

    #[test]
    fn zero_length_is_rejected() {
        let mut engine = BlockLearning::default();
        engine.observe(TelemetryMode::Learn, &batch(0, 0));

        assert!(engine.is_empty());
        assert_eq!(engine.stats().invalid_events, 1);
    }

    #[test]
    fn overflow_is_rejected() {
        let mut engine = BlockLearning::default();

        engine.observe(TelemetryMode::Learn, &batch(u64::MAX, 100));

        assert!(engine.is_empty());
        assert_eq!(engine.stats().invalid_events, 1);
    }

    #[test]
    fn excessive_range_is_rejected() {
        let mut engine = BlockLearning::default();

        engine.observe(TelemetryMode::Learn, &batch(0, u32::MAX));

        assert!(engine.is_empty());
        assert_eq!(engine.stats().invalid_events, 1);
    }

    #[test]
    fn full_capacity_preserves_existing_blocks() {
        let mut engine = BlockLearning::new(1);

        engine.observe(TelemetryMode::Learn, &batch(0, 100));
        engine.observe(TelemetryMode::Learn, &batch(BLOCK_BYTES, 100));
        engine.observe(TelemetryMode::Learn, &batch(0, 100));

        assert_eq!(engine.len(), 1);
        assert_eq!(engine.stats().rejected_blocks, 1);
        assert_eq!(engine.blocks().values().next().unwrap().hits, 2);
    }

    #[test]
    fn archive_identity_separates_blocks() {
        let mut engine = BlockLearning::default();

        let mut b = batch(0, 100);
        engine.observe(TelemetryMode::Learn, &b);

        b.archive = [43; 16];
        engine.observe(TelemetryMode::Learn, &b);

        assert_eq!(engine.len(), 2);
    }

    #[test]
    fn volume_names_separate_blocks() {
        let mut engine = BlockLearning::default();

        let mut b = batch(0, 100);
        engine.observe(TelemetryMode::Learn, &b);

        b.volumes.insert(1, b"other.pak".to_vec());
        engine.observe(TelemetryMode::Learn, &b);

        assert_eq!(engine.len(), 2);
    }

    #[test]
    fn history_accumulates_across_sessions() {
        let mut engine = BlockLearning::default();

        let mut b = batch(0, 100);
        engine.observe(TelemetryMode::Learn, &b);

        b.session = 2;
        engine.observe(TelemetryMode::Learn, &b);

        assert_eq!(engine.len(), 1);
        assert_eq!(engine.blocks().values().next().unwrap().hits, 2);
    }
}
