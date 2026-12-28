// SPDX-License-Identifier: GPL-3.0-or-later
//! CONTROL-only SSD planning. No DATA reads, writes or platform operations.

use crate::config::TelemetryMode;
use crate::control_wire::{SyncRequest, UNKNOWN_U32, UNKNOWN_U64};
use crate::learning_blocks::{BLOCK_BYTES, MAX_BLOCKS_PER_EVENT};
use crate::learning_session::SessionKey;
use crate::telemetry_decode::{Batch, DataWaitSample, Source};

use std::collections::BTreeMap;
use std::time::{Duration, Instant};

pub const MAX_MAP_BLOCKS: u32 = 163_840;
pub const MAX_MAP_MIB: u32 = MAX_MAP_BLOCKS / 4;

pub const MAX_TRACKED_BLOCKS: usize = 65_536;
pub const MAX_TRACKED_SESSIONS: usize = 4;

/// Per-session historical working set. Persistent storage is not capped here.
pub const MAX_HISTORY_ROWS: usize = 16_384;

pub const MIN_HITS: u64 = 2;

pub const EVIDENCE_TTL: Duration = Duration::from_secs(120);
pub const PRESSURE_TTL: Duration = Duration::from_secs(5);
pub const QUIET_TIME: Duration = Duration::from_secs(60);

pub const FREE_RESERVE_BYTES: u64 = 256 * 1024 * 1024;
pub const CAPACITY_STEP_MIB: u32 = 256;

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Block {
    pub volume: Vec<u8>,
    pub block: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RankedBlock {
    pub block: Block,
    pub hits: u64,
    pub score: u64,
    pub average_latency_us: Option<u64>,
    pub average_queue_us: Option<u64>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HistoricalEvidence {
    pub hits: u64,
    pub last_seen_unix: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProfileHistory {
    pub title_id: String,
    pub revision: String,
    pub total_hot: u64,
    pub rows: BTreeMap<Block, HistoricalEvidence>,
}

#[derive(Clone, Debug)]
struct Evidence {
    touched: Instant,
    source_hits: u64,
    ssd_hits: u64,
    latency_sum: u64,
    latency_samples: u64,
    queue_sum: u64,
    queue_samples: u64,
    last_request: Option<u64>,
}

impl Evidence {
    fn new(now: Instant) -> Self {
        Self {
            touched: now,
            source_hits: 0,
            ssd_hits: 0,
            latency_sum: 0,
            latency_samples: 0,
            queue_sum: 0,
            queue_samples: 0,
            last_request: None,
        }
    }

    fn hot(&self) -> bool {
        self.source_hits
            .saturating_add(self.ssd_hits) >= MIN_HITS
    }

    fn candidate(&self) -> bool {
        self.source_hits >= MIN_HITS && self.ssd_hits == 0
    }

    fn ranked(&self, block: Block) -> RankedBlock {
        let latency = self.latency_sum
            .checked_div(self.latency_samples);

        let queue = self.queue_sum
            .checked_div(self.queue_samples);

        // A ranking score, not a measured SSD latency saving.
        // Missing timing receives no bonus.
        let score = self.source_hits.saturating_mul(
            1u64
                .saturating_add(latency.unwrap_or(0))
                .saturating_add(queue.unwrap_or(0))
        );

        RankedBlock {
            block,
            hits: self.source_hits,
            score,
            average_latency_us: latency,
            average_queue_us: queue,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ConsoleState {
    pub used_blocks: Option<u32>,
    pub min_mib: Option<u32>,
    pub target_mib: Option<u32>,
    pub max_mib: Option<u32>,
    pub free_bytes: Option<u64>,
    pub usb_state: u8,
    pub learning_mode: u8,
}

impl ConsoleState {
    pub fn from_sync(r: &SyncRequest<'_>) -> Self {
        let known = |n: u32| {
            (n != UNKNOWN_U32).then_some(n)
        };

        Self {
            used_blocks: known(r.used_blocks),
            min_mib: known(r.min_mib),
            target_mib: known(r.target_mib),
            max_mib: known(r.max_mib),
            free_bytes: (r.free_bytes != UNKNOWN_U64)
                .then_some(r.free_bytes),
            usb_state: r.usb_state,
            learning_mode: r.learning_mode,
        }
    }

    fn limits(self) -> Option<(u32, u32, u32, u32, u64)> {
        let used = self.used_blocks?;
        let min = self.min_mib?;
        let target = self.target_mib?;
        let max = self.max_mib?.min(MAX_MAP_MIB);
        let free = self.free_bytes?;

        if used > MAX_MAP_BLOCKS
            || min > target
            || target > max
        {
            return None;
        }

        Some((used, min, target, max, free))
    }

    pub fn copy_room_blocks(self) -> Option<u32> {
        let (used, _, target, _, free) = self.limits()?;

        let free_blocks = free
            .saturating_sub(FREE_RESERVE_BYTES)
            / BLOCK_BYTES;

        let slot_room = target
            .saturating_mul(4)
            .saturating_sub(used);

        Some(
            u64::from(slot_room)
                .min(free_blocks) as u32
        )
    }
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
pub struct CapacityDecision {
    pub hot_blocks: usize,
    pub candidate_blocks: usize,
    pub pressure: Option<bool>,
    pub current_mib: Option<u32>,
    pub recommended_mib: Option<u32>,
    pub free_bytes: Option<u64>,
    pub reason: &'static str,
}

struct Session {
    touched: Instant,
    blocks: BTreeMap<Block, Evidence>,
    history: Option<ProfileHistory>,
    previous_wait: Option<DataWaitSample>,
    dropped: Option<u64>,
    valid_wait_at: Option<Instant>,
    positive_wait_at: Option<Instant>,
    quiet_since: Option<Instant>,
}

impl Session {
    fn new(now: Instant) -> Self {
        Self {
            touched: now,
            blocks: BTreeMap::new(),
            history: None,
            previous_wait: None,
            dropped: None,
            valid_wait_at: None,
            positive_wait_at: None,
            quiet_since: None,
        }
    }

    fn reset_wait(&mut self) {
        self.valid_wait_at = None;
        self.positive_wait_at = None;
        self.quiet_since = None;
    }

    fn observe_wait(&mut self, sample: DataWaitSample, now: Instant) {
        let previous = self.previous_wait.replace(sample);

        let Some(old) = previous else {
            self.reset_wait();
            return;
        };

        let Some(span) = sample.sample_us
            .checked_sub(old.sample_us)
        else {
            self.reset_wait();
            return;
        };

        let Some(dual) = sample.dual_wait_us
            .checked_sub(old.dual_wait_us)
        else {
            self.reset_wait();
            return;
        };

        let Some(single) = sample.single_worker_wait_us
            .checked_sub(old.single_worker_wait_us)
        else {
            self.reset_wait();
            return;
        };

        if span == 0
            || span > 5_000_000
            || sample.mode != old.mode
            || sample.mode != 2
            || dual > span.saturating_add(1)
            || sample.dual_episodes < old.dual_episodes
            || sample.single_reads < old.single_reads
            || (single > 0 && sample.single_reads == old.single_reads)
        {
            self.reset_wait();
            return;
        }

        if self.valid_wait_at.is_some_and(|last| {
            now.saturating_duration_since(last) >= PRESSURE_TTL
        }) {
            self.reset_wait();
        }

        // Only confirmed whole-pool Dual starvation is used here.
        // Single worker-time remains an independent telemetry metric.
        let pressure = dual > 0;

        self.valid_wait_at = Some(now);

        if pressure {
            self.positive_wait_at = Some(now);
            self.quiet_since = None;
        } else {
            self.quiet_since.get_or_insert(now);
        }
    }

    fn pressure(&self, now: Instant) -> Option<bool> {
        let last = self.valid_wait_at?;

        if now.saturating_duration_since(last) >= PRESSURE_TTL {
            return None;
        }

        Some(
            self.positive_wait_at.is_some_and(|at| {
                now.saturating_duration_since(at) < PRESSURE_TTL
            })
        )
    }

    fn counts(&self, now: Instant) -> (usize, usize) {
        let mut hot = 0;
        let mut candidates = 0;

        for row in self.blocks.values() {
            if now.saturating_duration_since(row.touched) >= EVIDENCE_TTL {
                continue;
            }

            hot += usize::from(row.hot());
            candidates += usize::from(row.candidate());
        }

        (hot, candidates)
    }
}

#[derive(Default)]
pub struct SsdPlanner {
    sessions: BTreeMap<SessionKey, Session>,
    last_prune: Option<Instant>,
}

fn valid_name(name: &[u8]) -> bool {
    !name.is_empty()
        && name.len() <= 32
        && name != b"."
        && name != b".."
        && name.iter().all(|&b| {
            b >= 32 && !matches!(b, b'/' | b'\\' | b':')
        })
}

impl SsdPlanner {
    pub fn has_recent_evidence(
        &self, key: &SessionKey, now: Instant,
    ) -> bool {
        self.sessions.get(key).is_some_and(|s| {
            now.saturating_duration_since(s.touched) < EVIDENCE_TTL
        })
    }

    pub fn current_pressure(
        &self, key: &SessionKey, now: Instant,
    ) -> Option<bool> {
        self.sessions.get(key).and_then(|s| s.pressure(now))
    }

    pub fn tracked_sessions(&self) -> usize {
        self.sessions.len()
    }

    pub fn tracked_blocks(&self) -> usize {
        self.sessions.values()
            .map(|s| s.blocks.len())
            .sum()
    }

    fn prune(&mut self, now: Instant) {
        if self.last_prune.is_some_and(|last| {
            now.saturating_duration_since(last) < Duration::from_secs(5)
        }) {
            return;
        }

        self.last_prune = Some(now);

        self.sessions.retain(|_, s| {
            now.saturating_duration_since(s.touched) < EVIDENCE_TTL
        });

        for s in self.sessions.values_mut() {
            s.blocks.retain(|_, row| {
                now.saturating_duration_since(row.touched) < EVIDENCE_TTL
            });
        }
    }

    pub fn observe(
        &mut self,
        mode: TelemetryMode,
        batch: &Batch,
        now: Instant,
    ) {
        if !mode.enabled() {
            return;
        }

        self.prune(now);

        let key = SessionKey {
            archive: batch.archive,
            root: batch.root.clone(),
            session: batch.session,
        };

        if !self.sessions.contains_key(&key)
            && self.sessions.len() >= MAX_TRACKED_SESSIONS
        {
            let victim = self.sessions.iter()
                .min_by_key(|(_, s)| s.touched)
                .map(|(k, _)| k.clone());

            if let Some(victim) = victim {
                self.sessions.remove(&victim);
            }
        }

        let other_blocks: usize = self.sessions.iter()
            .filter(|(k, _)| *k != &key)
            .map(|(_, s)| s.blocks.len())
            .sum();

        let limit = MAX_TRACKED_BLOCKS
            .saturating_sub(other_blocks);

        let s = self.sessions.entry(key)
            .or_insert_with(|| Session::new(now));

        s.touched = now;

        // A changed drop counter or reset makes the previous live interval
        // incomplete. Do not rank stale blocks or treat the gap as quiet.
        // Keep verified title history and existing reservations intact.
        if s.dropped.is_some_and(|previous| previous != batch.dropped) {
            s.blocks.clear();
            s.previous_wait = None;
            s.reset_wait();
        }
        s.dropped = Some(batch.dropped);

        if let Some(sample) = batch.data_wait {
            s.observe_wait(sample, now);
        }

        for event in &batch.events {
            if !event.ok || event.length == 0 {
                continue;
            }

            let Some(name) = batch.volumes.get(&event.volume) else {
                continue;
            };

            if !valid_name(name) {
                continue;
            }

            let Some(end) = event.offset
                .checked_add(u64::from(event.length))
            else {
                continue;
            };

            let first = event.offset / BLOCK_BYTES;
            let last = (end - 1) / BLOCK_BYTES;

            if last >= (1 << 24)
                || last - first + 1 > MAX_BLOCKS_PER_EVENT
            {
                continue;
            }

            let request = event.timing
                .map(|t| t.request_id)
                .filter(|id| *id != 0);

            let queue = event.timing.and_then(|t| t.queue_us());

            for block in first..=last {
                let key = Block {
                    volume: name.clone(),
                    block: block as u32,
                };

                if s.blocks.len() >= limit
                    && !s.blocks.contains_key(&key)
                {
                    continue;
                }

                let row = s.blocks.entry(key)
                    .or_insert_with(|| Evidence::new(now));

                if now.saturating_duration_since(row.touched)
                    >= EVIDENCE_TTL
                {
                    *row = Evidence::new(now);
                }

                if request.is_some()
                    && request == row.last_request
                {
                    continue;
                }

                row.touched = now;
                row.last_request = request;

                if event.source == Source::Ssd {
                    row.ssd_hits = row.ssd_hits.saturating_add(1);
                    continue;
                }

                row.source_hits = row.source_hits.saturating_add(1);

                row.latency_samples =
                    row.latency_samples.saturating_add(1);

                row.latency_sum = row.latency_sum
                    .saturating_add(u64::from(event.latency_us));

                if let Some(queue) = queue {
                    row.queue_samples =
                        row.queue_samples.saturating_add(1);

                    row.queue_sum =
                        row.queue_sum.saturating_add(queue);
                }
            }
        }
    }

    /// Install verified historical evidence without changing live counters,
    /// pressure timestamps or observed latency measurements.
    pub fn install_history(
        &mut self,
        key: &SessionKey,
        history: Option<ProfileHistory>,
    ) -> bool {
        let Some(session) = self.sessions.get_mut(key) else {
            return false;
        };

        if history.as_ref().is_some_and(|h| {
            h.rows.len() > MAX_HISTORY_ROWS
                || h.total_hot < h.rows.len() as u64
                || h.rows.values().any(|row| row.hits < MIN_HITS)
        }) {
            return false;
        }

        session.history = history;
        true
    }

    pub fn history(&self, key: &SessionKey) -> Option<&ProfileHistory> {
        self.sessions.get(key)?.history.as_ref()
    }

    /// Historical preparation candidates, independent of live starvation.
    /// This does not authorize writes or claim that blocks are SSD-resident.
    pub fn historical_candidates(
        &self,
        key: &SessionKey,
        limit: usize,
    ) -> Vec<Block> {
        let Some(history) = self.history(key) else {
            return Vec::new();
        };

        let mut rows: Vec<_> = history.rows.iter().collect();

        rows.sort_unstable_by(|(a_block, a), (b_block, b)| {
            b.hits.cmp(&a.hits)
                .then_with(|| b.last_seen_unix.cmp(&a.last_seen_unix))
                .then_with(|| a_block.cmp(b_block))
        });

        rows.into_iter()
            .take(limit.min(MAX_HISTORY_ROWS))
            .map(|(block, _)| block.clone())
            .collect()
    }

    pub fn ranked(
        &self,
        key: &SessionKey,
        now: Instant,
    ) -> Vec<RankedBlock> {
        let Some(s) = self.sessions.get(key) else {
            return Vec::new();
        };

        if s.pressure(now) != Some(true) {
            return Vec::new();
        }

        let mut rows: Vec<_> = s.blocks.iter()
            .filter(|(_, row)| {
                row.candidate()
                    && now.saturating_duration_since(row.touched)
                        < EVIDENCE_TTL
            })
            .map(|(key, row)| row.ranked(key.clone()))
            .collect();

        // History contributes a bounded ranking bonus, never a fake
        // live hit, latency measurement or pressure sample.
        let priority = |row: &RankedBlock| {
            let hits = s.history.as_ref()
                .and_then(|h| h.rows.get(&row.block))
                .map_or(0, |h| h.hits);

            let bonus = if hits >= MIN_HITS {
                u64::from(hits.ilog2().min(10)) * 5
            } else {
                0
            };

            u128::from(row.score) * u128::from(100 + bonus)
        };

        rows.sort_unstable_by(|a, b| {
            priority(b).cmp(&priority(a))
                .then_with(|| b.score.cmp(&a.score))
                .then_with(|| a.block.cmp(&b.block))
        });

        rows
    }

    pub fn capacity(
        &self,
        key: &SessionKey,
        console: ConsoleState,
        now: Instant,
    ) -> CapacityDecision {
        let session = self.sessions.get(key);

        let (hot, candidates) = session
            .map(|s| s.counts(now))
            .unwrap_or((0, 0));

        let pressure = session.and_then(|s| s.pressure(now));

        let mut decision = CapacityDecision {
            hot_blocks: hot,
            candidate_blocks: candidates,
            pressure,
            current_mib: console.target_mib,
            recommended_mib: None,
            free_bytes: console.free_bytes,
            reason: "unknown_capacity",
        };

        let Some((used, min, target, max, free)) = console.limits() else {
            return decision;
        };

        decision.recommended_mib = Some(target);

        if min == max {
            decision.reason = "fixed_capacity";
            return decision;
        }

        if !matches!(console.usb_state, 2 | crate::control_wire::USB_FILLER_READY)
            || !matches!(console.learning_mode, 1 | 2)
        {
            decision.reason = "source_unavailable";
            return decision;
        }

        let free_blocks = free.saturating_sub(FREE_RESERVE_BYTES)
            / BLOCK_BYTES;

        let feasible = (
            u64::from(used)
                .saturating_add(free_blocks) / 4
        ).min(u64::from(max)) as u32;

        if feasible < min {
            decision.reason = "insufficient_free_space";
            return decision;
        }

        let hot_mib = (hot as u32).div_ceil(4);
        let desired = hot_mib.clamp(min, max).min(feasible);

        if target > feasible {
            decision.recommended_mib = Some(feasible);
            decision.reason = "disk_pressure";
            return decision;
        }

        if pressure == Some(true) && desired > target {
            decision.recommended_mib = Some(
                desired.min(target.saturating_add(CAPACITY_STEP_MIB))
            );
            decision.reason = "grow_hot_set";
            return decision;
        }

        let quiet = session
            .and_then(|s| s.quiet_since)
            .is_some_and(|at| {
                now.saturating_duration_since(at) >= QUIET_TIME
            });

        if pressure == Some(false) && quiet && desired < target {
            // A quiet reader can be evidence that SSD assist works.
            // Do not shrink an occupied map solely because recent
            // starvation disappeared. Actual eviction requires separate
            // confirmed benefit and anti-thrashing evidence.
            if used != 0 {
                decision.reason = "hold_resident_map";
                return decision;
            }

            let history_floor = session
                .and_then(|s| s.history.as_ref())
                .map_or(min, |history| {
                    history.total_hot.div_ceil(4)
                        .min(u64::from(max)) as u32
                });

            let quiet_desired = desired.max(history_floor.min(feasible));

            if quiet_desired >= target {
                decision.reason = "hold_history";
                return decision;
            }

            decision.recommended_mib = Some(
                quiet_desired.max(target.saturating_sub(CAPACITY_STEP_MIB))
            );
            decision.reason = "shrink_quiet";
            return decision;
        }

        decision.reason = if pressure.is_none() {
            "waiting_for_measurement"
        } else {
            "hold"
        };

        decision
    }

    pub fn copy_plan(
        &self,
        key: &SessionKey,
        console: ConsoleState,
        now: Instant,
    ) -> Vec<RankedBlock> {
        if !matches!(console.usb_state, 2 | crate::control_wire::USB_FILLER_READY)
            || !matches!(console.learning_mode, 1 | 2)
        {
            return Vec::new();
        }

        let Some(room) = console.copy_room_blocks() else {
            // Unknown available disk space is never treated as measured.
            return Vec::new();
        };

        let mut rows = self.ranked(key, now);
        rows.truncate(room as usize);
        rows
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::telemetry_decode::{Event, ReadTiming};

    fn key() -> SessionKey {
        SessionKey {
            archive: [7; 16],
            root: b"fixture".to_vec(),
            session: 11,
        }
    }

    fn console() -> ConsoleState {
        ConsoleState {
            used_blocks: Some(0),
            min_mib: Some(0),
            target_mib: Some(8),
            max_mib: Some(64),
            free_bytes: Some(2 * 1024 * 1024 * 1024),
            usb_state: 2,
            learning_mode: 1,
        }
    }

    fn event(
        block: u64,
        source: Source,
        latency: u32,
        queue: u64,
        id: u64,
    ) -> Event {
        Event {
            end_us: id + 10_000,
            offset: block * BLOCK_BYTES,
            length: BLOCK_BYTES as u32,
            latency_us: latency,
            volume: 1,
            source,
            ok: true,
            timing: Some(ReadTiming {
                request_id: id,
                queued_at_us: Some(id),
                claimed_at_us: Some(id + queue),
                queued_windows: Some(1),
                claimed_windows: Some(1),
            }),
        }
    }

    fn batch(tick: u64, waited: u64) -> Batch {
        let k = key();

        Batch {
            archive: k.archive,
            session: k.session,
            dropped: 0,
            root: k.root,
            volumes: BTreeMap::from([
                (1, b"data.pak".to_vec()),
            ]),
            events: vec![
                event(0, Source::Lan, 100, 0, tick * 10 + 1),
                event(1, Source::Usb, 500, 300, tick * 10 + 2),
                event(2, Source::Ssd, 50, 0, tick * 10 + 3),
            ],
            meter: None,
            data_wait: Some(DataWaitSample {
                sample_us: tick * 1_000_000,
                mode: 2,
                dual_wait_us: waited,
                dual_episodes: u64::from(waited != 0),
                dual_active: false,
                single_worker_wait_us: 0,
                single_reads: 0,
            }),
        }
    }

    fn learned(now: Instant) -> SsdPlanner {
        let mut planner = SsdPlanner::default();

        planner.observe(
            TelemetryMode::Learn,
            &batch(1, 0),
            now,
        );

        planner.observe(
            TelemetryMode::Learn,
            &batch(2, 20_000),
            now + Duration::from_secs(1),
        );

        planner
    }

    #[test]
    fn historical_bonus_changes_priority_without_faking_live_metrics() {
        let t = Instant::now();
        let mut p = SsdPlanner::default();

        for tick in 1..=2 {
            let mut input = batch(tick, if tick == 1 { 0 } else { 20_000 });
            let e = &mut input.events[0];

            e.latency_us = 500;

            if let Some(timing) = e.timing.as_mut() {
                timing.claimed_at_us = timing.queued_at_us.map(|v| v + 300);
            }

            p.observe(
                TelemetryMode::Learn,
                &input,
                t + Duration::from_secs(tick - 1),
            );
        }

        let at = t + Duration::from_secs(1);

        let before = p.ranked(&key(), at);

        assert_eq!(before.len(), 2);
        assert_eq!(before[0].block.block, 0);
        assert_eq!(before[0].score, before[1].score);

        let historical = Block {
            volume: b"data.pak".to_vec(),
            block: 1,
        };

        assert!(p.install_history(&key(), Some(ProfileHistory {
            title_id: "PPSA12345".into(),
            revision: "fixture".into(),
            total_hot: 1,
            rows: BTreeMap::from([(
                historical.clone(),
                HistoricalEvidence {
                    hits: 128,
                    last_seen_unix: 100,
                },
            )]),
        })));

        let after = p.ranked(&key(), at);

        assert_eq!(after[0].block.block, 1);
        assert_eq!(after[0].hits, before[1].hits);
        assert_eq!(after[0].score, before[1].score);
        assert_eq!(
            after[0].average_latency_us,
            before[1].average_latency_us
        );

        assert_eq!(p.historical_candidates(&key(), 1), vec![historical]);

        // History is not recent starvation.
        assert!(p.ranked(&key(), at + Duration::from_secs(10)).is_empty());
    }

    #[test]
    fn historical_capacity_hold_protects_preparation_budget() {
        let t = Instant::now();
        let mut p = learned(t);

        for i in 2..=65 {
            p.observe(
                TelemetryMode::Learn,
                &batch(i + 1, 20_000),
                t + Duration::from_secs(i),
            );
        }

        assert!(p.install_history(&key(), Some(ProfileHistory {
            title_id: "PPSA12345".into(),
            revision: "fixture".into(),
            total_hot: 32,
            rows: BTreeMap::new(),
        })));

        let d = p.capacity(
            &key(),
            console(),
            t + Duration::from_secs(65),
        );

        assert_eq!(d.recommended_mib, Some(8));
        assert_eq!(d.reason, "hold_history");
    }

    #[test]
    fn quiet_reader_does_not_shrink_an_occupied_map() {
        let t = Instant::now();
        let mut p = learned(t);

        for i in 2..=65 {
            p.observe(
                TelemetryMode::Learn,
                &batch(i + 1, 20_000),
                t + Duration::from_secs(i),
            );
        }

        let mut c = console();
        c.used_blocks = Some(4);

        let d = p.capacity(
            &key(),
            c,
            t + Duration::from_secs(65),
        );

        assert_eq!(d.pressure, Some(false));
        assert_eq!(d.recommended_mib, Some(8));
        assert_eq!(d.reason, "hold_resident_map");
    }

    #[test]
    fn ranks_repeated_source_reads_by_observed_cost() {
        let t = Instant::now();
        let p = learned(t);

        let rows = p.ranked(
            &key(),
            t + Duration::from_secs(1),
        );

        assert_eq!(rows.len(), 2);

        assert_eq!(rows[0].block.block, 1);
        assert_eq!(rows[0].hits, 2);
        assert_eq!(rows[0].average_queue_us, Some(300));

        assert_eq!(rows[1].block.block, 0);
        assert!(rows[0].score > rows[1].score);

        // An observed SSD-resident block is not copied again.
        assert!(!rows.iter().any(|r| r.block.block == 2));
    }

    #[test]
    fn stale_pressure_does_not_produce_plan() {
        let t = Instant::now();
        let p = learned(t);

        assert!(p.ranked(
            &key(),
            t + Duration::from_secs(10)
        ).is_empty());
    }

    #[test]
    fn unknown_disk_space_is_not_assumed() {
        let t = Instant::now();
        let p = learned(t);
        let mut c = console();

        c.free_bytes = None;

        let now = t + Duration::from_secs(1);

        assert!(p.copy_plan(&key(), c, now).is_empty());

        let decision = p.capacity(&key(), c, now);

        assert_eq!(decision.recommended_mib, None);
        assert_eq!(decision.reason, "unknown_capacity");
    }

    #[test]
    fn capacity_grows_for_hot_set_with_real_pressure() {
        let t = Instant::now();
        let p = learned(t);
        let mut c = console();

        c.target_mib = Some(0);

        let d = p.capacity(
            &key(),
            c,
            t + Duration::from_secs(1)
        );

        assert_eq!(d.pressure, Some(true));
        assert_eq!(d.recommended_mib, Some(1));
        assert_eq!(d.reason, "grow_hot_set");
    }

    #[test]
    fn capacity_shrinks_only_after_sustained_quiet() {
        let t = Instant::now();
        let mut p = learned(t);

        let c = console();

        for i in 2..=65 {
            p.observe(
                TelemetryMode::Learn,
                &batch(i + 1, 20_000),
                t + Duration::from_secs(i),
            );
        }

        let d = p.capacity(
            &key(),
            c,
            t + Duration::from_secs(65),
        );

        assert_eq!(d.pressure, Some(false));
        assert_eq!(d.recommended_mib, Some(1));
        assert_eq!(d.reason, "shrink_quiet");
    }

    #[test]
    fn fixed_limits_are_preserved() {
        let t = Instant::now();
        let p = learned(t);
        let mut c = console();

        c.min_mib = Some(8);
        c.max_mib = Some(8);

        let d = p.capacity(
            &key(),
            c,
            t + Duration::from_secs(1),
        );

        assert_eq!(d.recommended_mib, Some(8));
        assert_eq!(d.reason, "fixed_capacity");
    }

    #[test]
    fn copy_plan_never_exceeds_existing_capacity() {
        let t = Instant::now();
        let p = learned(t);
        let mut c = console();

        c.target_mib = Some(1);
        c.used_blocks = Some(3);

        let rows = p.copy_plan(
            &key(),
            c,
            t + Duration::from_secs(1),
        );

        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].block.block, 1);

        c.free_bytes = Some(FREE_RESERVE_BYTES);
        assert!(p.copy_plan(
            &key(),
            c,
            t + Duration::from_secs(1)
        ).is_empty());
    }

    #[test]
    fn different_sessions_do_not_share_plans() {
        let t = Instant::now();
        let p = learned(t);

        let mut k = key();
        k.session += 1;

        assert!(p.ranked(
            &k,
            t + Duration::from_secs(1)
        ).is_empty());
    }

    #[test]
    fn repeated_request_id_is_not_an_extra_hit() {
        let t = Instant::now();
        let mut p = SsdPlanner::default();

        let mut b = batch(1, 0);
        let row = b.events[0].clone();

        b.events = vec![row.clone(), row];

        p.observe(TelemetryMode::Learn, &b, t);

        let mut pressure = batch(2, 10_000);
        pressure.events.clear();

        p.observe(
            TelemetryMode::Learn,
            &pressure,
            t + Duration::from_secs(1),
        );

        assert!(p.ranked(
            &key(),
            t + Duration::from_secs(1)
        ).is_empty());
    }

    #[test]
    fn single_worker_time_is_not_whole_pool_pressure() {
        let now = Instant::now();
        let mut p = SsdPlanner::default();

        let mut first = batch(1, 0);
        let mut second = batch(2, 0);

        first.data_wait.as_mut().unwrap().mode = 1;

        let wait = second.data_wait.as_mut().unwrap();
        wait.mode = 1;
        wait.single_worker_wait_us = 500_000;
        wait.single_reads = 2;

        p.observe(TelemetryMode::Learn, &first, now);

        let t = now + Duration::from_secs(1);

        p.observe(TelemetryMode::Learn, &second, t);

        assert_eq!(p.current_pressure(&key(), t), None);
        assert!(p.ranked(&key(), t).is_empty());
    }

    #[test]
    fn lost_telemetry_restarts_live_evidence_without_losing_history() {
        let now = Instant::now();
        let k = key();
        let mut p = learned(now);
        let at = now + Duration::from_secs(1);
        assert_eq!(p.current_pressure(&k, at), Some(true));
        assert!(!p.ranked(&k, at).is_empty());

        let history = ProfileHistory {
            title_id: "PPSA00001".into(),
            revision: "fixture".into(),
            total_hot: 1,
            rows: BTreeMap::from([(Block {
                volume: b"data.pak".to_vec(),
                block: 1,
            }, HistoricalEvidence { hits: MIN_HITS, last_seen_unix: 1 })]),
        };
        assert!(p.install_history(&k, Some(history.clone())));

        let mut lost = batch(3, 40_000);
        lost.dropped = 1;
        let lost_at = now + Duration::from_secs(2);
        p.observe(TelemetryMode::Learn, &lost, lost_at);
        assert_eq!(p.current_pressure(&k, lost_at), None);
        assert!(p.ranked(&k, lost_at).is_empty());
        assert_eq!(p.history(&k), Some(&history));

        let mut next = batch(4, 60_000);
        next.dropped = 1;
        let next_at = now + Duration::from_secs(3);
        p.observe(TelemetryMode::Learn, &next, next_at);
        assert_eq!(p.current_pressure(&k, next_at), Some(true));
        assert!(!p.ranked(&k, next_at).is_empty());

        let reset = batch(5, 80_000);
        let reset_at = now + Duration::from_secs(4);
        p.observe(TelemetryMode::Learn, &reset, reset_at);
        assert_eq!(p.current_pressure(&k, reset_at), None);
        assert!(p.ranked(&k, reset_at).is_empty());
    }

    #[test]
    fn off_mode_does_not_learn() {
        let t = Instant::now();
        let mut p = SsdPlanner::default();

        p.observe(TelemetryMode::Off, &batch(1, 0), t);

        assert_eq!(p.tracked_sessions(), 0);
        assert_eq!(p.tracked_blocks(), 0);
    }
}
