// SPDX-License-Identifier: GPL-3.0-or-later

use crate::config::TelemetryMode;
use crate::learning_session::SessionKey;
use crate::telemetry_decode::{Batch, DataWaitSample, Source};
use std::collections::BTreeMap;

pub const WINDOW_US: u64 = 5_000_000;
pub const MAX_INTERVALS: usize = 8192;
pub const MAX_SESSIONS: usize = 16;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DataWaitStats {
    pub sample: DataWaitSample,
    pub interval_us: Option<u64>,
    pub dual_interval_wait_us: Option<u64>,
    pub single_interval_wait_us: Option<u64>,
}

impl DataWaitStats {
    fn new(sample: DataWaitSample, previous: Option<Self>) -> Self {
        let mut result = Self {
            sample,
            interval_us: None,
            dual_interval_wait_us: None,
            single_interval_wait_us: None,
        };

        let Some(previous) = previous else {
            return result;
        };

        let old = previous.sample;

        if sample.mode != old.mode {
            return result;
        }

        let Some(span) = sample.sample_us.checked_sub(old.sample_us) else {
            return result;
        };

        let Some(dual) = sample.dual_wait_us.checked_sub(old.dual_wait_us) else {
            return result;
        };

        let Some(single) = sample.single_worker_wait_us
            .checked_sub(old.single_worker_wait_us)
        else {
            return result;
        };

        if span == 0
            || dual > span.saturating_add(1)
            || sample.dual_episodes < old.dual_episodes
            || sample.single_reads < old.single_reads
        {
            return result;
        }

        result.interval_us = Some(span);
        result.dual_interval_wait_us = Some(dual);
        result.single_interval_wait_us = Some(single);

        result
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TimingStats {
    pub window_start_us: u64,
    pub window_end_us: u64,
    pub observed_span_us: u64,
    pub active_us: u64,
    pub idle_us: u64,
    pub lan_active_us: u64,
    pub usb_active_us: u64,
    pub ssd_active_us: u64,
    pub lan_usb_overlap_us: u64,
    pub lan_ssd_overlap_us: u64,
    pub usb_ssd_overlap_us: u64,
    pub all_sources_overlap_us: u64,
    pub parallel_us: u64,
    pub peak_parallel: u32,
    pub peak_lan: u32,
    pub peak_usb: u32,
    pub peak_ssd: u32,
    pub retained_intervals: usize,
    pub dropped_intervals: u64,
    pub invalid_events: u64,
    pub identified_events: u64,
    pub grouped_windows: u64,
    pub queue_samples: u64,
    pub queue_total_us: u64,
    pub queue_peak_us: u64,
    pub depth_samples: u64,
    pub peak_queued_windows: u16,
    pub peak_claimed_windows: u16,
    pub data_wait: Option<DataWaitStats>,
    pub wait_received_age_ms: Option<u64>,
}

#[derive(Debug, Clone, Copy)]
struct Interval {
    request_id: u64,
    start: u64,
    end: u64,
    source: usize,
}

#[derive(Debug, Clone, Copy)]
struct Edge {
    time: u64,
    source: usize,
    delta: i32,
}

#[derive(Default)]
struct Timeline {
    intervals: Vec<Interval>,
    latest: u64,
    touched: u64,
    dropped: u64,
    invalid: u64,
    identified_events: u64,
    grouped_windows: u64,
    queue_samples: u64,
    queue_total_us: u64,
    queue_peak_us: u64,
    depth_samples: u64,
    peak_queued_windows: u16,
    peak_claimed_windows: u16,
    data_wait: Option<DataWaitStats>,
    wait_received: Option<std::time::Instant>,
}

pub struct TimingEngine {
    sessions: BTreeMap<SessionKey, Timeline>,
    capacity: usize,
    interval_limit: usize,
    clock: u64,
    evicted: u64,
}

impl Default for TimingEngine {
    fn default() -> Self {
        Self::new(MAX_SESSIONS, MAX_INTERVALS)
    }
}

fn source_index(source: Source) -> usize {
    match source {
        Source::Lan => 0,
        Source::Usb => 1,
        Source::Ssd => 2,
    }
}

impl TimingEngine {
    pub fn new(sessions: usize, intervals: usize) -> Self {
        Self {
            sessions: BTreeMap::new(),
            capacity: sessions.clamp(1, MAX_SESSIONS),
            interval_limit: intervals.clamp(1, MAX_INTERVALS),
            clock: 0,
            evicted: 0,
        }
    }

    pub fn len(&self) -> usize {
        self.sessions.len()
    }

    pub fn is_empty(&self) -> bool {
        self.sessions.is_empty()
    }

    pub fn evicted(&self) -> u64 {
        self.evicted
    }

    pub fn observe(&mut self, mode: TelemetryMode, batch: &Batch) -> Option<SessionKey> {
        if !mode.deep() {
            return None;
        }

        let key = SessionKey {
            archive: batch.archive,
            root: batch.root.clone(),
            session: batch.session,
        };

        self.clock = self.clock.saturating_add(1);

        if !self.sessions.contains_key(&key) && self.sessions.len() >= self.capacity {
            let oldest = self
                .sessions
                .iter()
                .min_by_key(|(_, state)| state.touched)
                .map(|(key, _)| key.clone());

            if let Some(oldest) = oldest {
                self.sessions.remove(&oldest);
                self.evicted = self.evicted.saturating_add(1);
            }
        }

        let state = self.sessions.entry(key.clone()).or_default();
        state.touched = self.clock;

        if let Some(sample) = batch.data_wait {
            let newer = state.data_wait.as_ref().map_or(
                true,
                |old| sample.sample_us > old.sample.sample_us,
            );

            if newer {
                state.data_wait = Some(
                    DataWaitStats::new(sample, state.data_wait)
                );
                state.wait_received = Some(std::time::Instant::now());
            }
        }

        // Bounded by retained intervals; also deduplicates between batches.
        let mut seen: BTreeMap<u64, (u64, u64, usize)> = state.intervals.iter()
            .filter(|row| row.request_id != 0)
            .map(|row| (row.request_id, (row.start, row.end, row.source)))
            .collect();

        for event in &batch.events {
            if !event.ok {
                continue;
            }

            let duration = u64::from(event.latency_us);

            let Some(start) = event.end_us.checked_sub(duration) else {
                state.invalid = state.invalid.saturating_add(1);
                continue;
            };

            if duration == 0
                || event.length == 0
                || event.offset.checked_add(u64::from(event.length)).is_none()
                || !batch.volumes.contains_key(&event.volume)
            {
                state.invalid = state.invalid.saturating_add(1);
                continue;
            }

            state.latest = state.latest.max(event.end_us);

            let source = source_index(event.source);
            let request_id = event.timing.map_or(0, |t| t.request_id);
            let signature = (start, event.end_us, source);

            let duplicate = if request_id != 0 {
                match seen.get(&request_id) {
                    Some(previous) if *previous != signature => {
                        state.invalid = state.invalid.saturating_add(1);
                        continue;
                    }
                    Some(_) => true,
                    None => {
                        seen.insert(request_id, signature);
                        false
                    }
                }
            } else {
                false
            };

            // Window-level dispatch measurements remain independent of
            // physical operation grouping.
            if let Some(t) = event.timing {
                if request_id != 0 {
                    state.identified_events = state.identified_events.saturating_add(1);
                }

                if let Some(wait) = t.queue_us() {
                    state.queue_samples = state.queue_samples.saturating_add(1);
                    state.queue_total_us = state.queue_total_us.saturating_add(wait);
                    state.queue_peak_us = state.queue_peak_us.max(wait);
                }

                if let (Some(q), Some(c)) = (t.queued_windows, t.claimed_windows) {
                    state.depth_samples = state.depth_samples.saturating_add(1);
                    state.peak_queued_windows = state.peak_queued_windows.max(q);
                    state.peak_claimed_windows = state.peak_claimed_windows.max(c);
                }
            }

            if duplicate {
                state.grouped_windows = state.grouped_windows.saturating_add(1);
                continue;
            }

            state.intervals.push(Interval {
                request_id,
                start,
                end: event.end_us,
                source,
            });
        }

        let cutoff = state.latest.saturating_sub(WINDOW_US);

        state.intervals.retain(|row| row.end > cutoff);

        if state.intervals.len() > self.interval_limit {
            state.intervals.sort_unstable_by_key(|row| row.end);

            let excess = state.intervals.len() - self.interval_limit;

            state.intervals.drain(..excess);

            state.dropped = state.dropped.saturating_add(excess as u64);
        }

        Some(key)
    }

    pub fn snapshot(&self, key: &SessionKey) -> Option<TimingStats> {
        let state = self.sessions.get(key)?;

        let cutoff = state.latest.saturating_sub(WINDOW_US);

        let mut stats = TimingStats {
            retained_intervals: state.intervals.len(),
            dropped_intervals: state.dropped,
            invalid_events: state.invalid,
            identified_events: state.identified_events,
            grouped_windows: state.grouped_windows,
            queue_samples: state.queue_samples,
            queue_total_us: state.queue_total_us,
            queue_peak_us: state.queue_peak_us,
            depth_samples: state.depth_samples,
            peak_queued_windows: state.peak_queued_windows,
            peak_claimed_windows: state.peak_claimed_windows,
            data_wait: state.data_wait,
            wait_received_age_ms: state.wait_received.map(|t|
                t.elapsed().as_millis().min(u128::from(u64::MAX)) as u64
            ),
            ..TimingStats::default()
        };

        let mut edges = Vec::with_capacity(state.intervals.len() * 2);

        for row in &state.intervals {
            let start = row.start.max(cutoff);

            if start >= row.end {
                continue;
            }

            edges.push(Edge {
                time: start,
                source: row.source,
                delta: 1,
            });

            edges.push(Edge {
                time: row.end,
                source: row.source,
                delta: -1,
            });
        }

        if edges.is_empty() {
            return Some(stats);
        }

        edges.sort_unstable_by_key(|edge| edge.time);

        let first = edges[0].time;
        let last = edges.last().unwrap().time;

        stats.window_start_us = first;
        stats.window_end_us = last;
        stats.observed_span_us = last - first;

        let mut active = [0i32; 3];
        let mut previous = first;
        let mut i = 0;

        while i < edges.len() {
            let now = edges[i].time;
            let elapsed = now - previous;

            let lan = active[0] > 0;
            let usb = active[1] > 0;
            let ssd = active[2] > 0;
            let total = active.iter().sum::<i32>();

            if total > 0 {
                stats.active_us += elapsed;
            } else {
                stats.idle_us += elapsed;
            }

            if total > 1 {
                stats.parallel_us += elapsed;
            }

            if lan {
                stats.lan_active_us += elapsed;
            }

            if usb {
                stats.usb_active_us += elapsed;
            }

            if ssd {
                stats.ssd_active_us += elapsed;
            }

            if lan && usb {
                stats.lan_usb_overlap_us += elapsed;
            }

            if lan && ssd {
                stats.lan_ssd_overlap_us += elapsed;
            }

            if usb && ssd {
                stats.usb_ssd_overlap_us += elapsed;
            }

            if lan && usb && ssd {
                stats.all_sources_overlap_us += elapsed;
            }

            while i < edges.len() && edges[i].time == now {
                let edge = edges[i];
                active[edge.source] += edge.delta;
                i += 1;
            }

            debug_assert!(active.iter().all(|&n| n >= 0));

            stats.peak_lan = stats.peak_lan.max(active[0] as u32);

            stats.peak_usb = stats.peak_usb.max(active[1] as u32);

            stats.peak_ssd = stats.peak_ssd.max(active[2] as u32);

            stats.peak_parallel = stats.peak_parallel.max(active.iter().sum::<i32>() as u32);

            previous = now;
        }

        Some(stats)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::telemetry_decode::Event;

    fn event(source: Source, start: u64, end: u64) -> Event {
        Event {
            end_us: end,
            offset: 0,
            length: 262144,
            latency_us: (end - start) as u32,
            volume: 1,
            source,
            ok: true,
            timing: None,
        }
    }

    fn batch(session: u64, events: Vec<Event>) -> Batch {
        Batch {
            archive: [42; 16],
            session,
            dropped: 0,
            root: b"fixture".to_vec(),
            volumes: BTreeMap::from([(1, b"data.pak".to_vec())]),
            events,
            meter: None,
            data_wait: None,
        }
    }

    fn observe(engine: &mut TimingEngine, session: u64, events: Vec<Event>) -> SessionKey {
        engine
            .observe(TelemetryMode::DeepLearn, &batch(session, events))
            .unwrap()
    }

    #[test]
    fn merged_usb_windows_count_as_one_operation_across_batches() {
        use crate::telemetry_decode::ReadTiming;

        let mut engine = TimingEngine::default();
        let mut first = event(Source::Usb, 300, 500);
        first.timing = Some(ReadTiming {
            request_id: 7,
            queued_at_us: Some(100),
            claimed_at_us: Some(200),
            queued_windows: Some(3),
            claimed_windows: Some(2),
        });

        let mut second = first.clone();
        second.offset = 262144;
        second.timing.as_mut().unwrap().queued_at_us = Some(120);

        let key = observe(&mut engine, 1, vec![first]);
        observe(&mut engine, 1, vec![second]);

        let s = engine.snapshot(&key).unwrap();
        assert_eq!(s.retained_intervals, 1);
        assert_eq!(s.peak_usb, 1);
        assert_eq!(s.peak_parallel, 1);
        assert_eq!(s.identified_events, 2);
        assert_eq!(s.grouped_windows, 1);
        assert_eq!(s.queue_samples, 2);
        assert_eq!(s.queue_total_us, 180);
        assert_eq!(s.queue_peak_us, 100);
        assert_eq!(s.peak_queued_windows, 3);
        assert_eq!(s.peak_claimed_windows, 2);
    }

    #[test]
    fn data_wait_baseline_delta_and_stale_sample() {
        let mut engine = TimingEngine::default();

        let mut b = batch(1, vec![]);
        b.data_wait = Some(DataWaitSample {
            sample_us: 1000,
            mode: 2,
            dual_wait_us: 100,
            dual_episodes: 1,
            dual_active: true,
            single_worker_wait_us: 0,
            single_reads: 0,
        });

        let key = engine.observe(TelemetryMode::DeepLearn, &b).unwrap();

        let first = engine.snapshot(&key).unwrap().data_wait.unwrap();
        assert_eq!(first.interval_us, None);

        let mut next = b.data_wait.unwrap();
        next.sample_us = 2000;
        next.dual_wait_us = 350;
        next.dual_active = false;

        b.data_wait = Some(next);
        engine.observe(TelemetryMode::DeepLearn, &b);

        let current = engine.snapshot(&key).unwrap().data_wait.unwrap();

        assert_eq!(current.interval_us, Some(1000));
        assert_eq!(current.dual_interval_wait_us, Some(250));
        assert!(!current.sample.dual_active);

        next.sample_us = 1500;
        b.data_wait = Some(next);
        engine.observe(TelemetryMode::DeepLearn, &b);

        assert_eq!(
            engine.snapshot(&key).unwrap().data_wait.unwrap(),
            current
        );

        next.sample_us = 3000;
        next.mode = 1;
        b.data_wait = Some(next);

        engine.observe(TelemetryMode::DeepLearn, &b);

        assert_eq!(
            engine.snapshot(&key).unwrap().data_wait.unwrap().interval_us,
            None
        );
    }

    #[test]
    fn off_and_learn_do_not_collect() {
        let mut engine = TimingEngine::default();

        let b = batch(1, vec![event(Source::Lan, 0, 100)]);

        for mode in [TelemetryMode::Off, TelemetryMode::Learn] {
            assert!(engine.observe(mode, &b).is_none());
        }

        assert!(engine.is_empty());
    }

    #[test]
    fn overlap_across_messages() {
        let mut engine = TimingEngine::default();

        let key = observe(&mut engine, 1, vec![event(Source::Lan, 0, 100)]);

        observe(&mut engine, 1, vec![event(Source::Usb, 50, 150)]);

        let s = engine.snapshot(&key).unwrap();

        assert_eq!(s.lan_usb_overlap_us, 50);
        assert_eq!(s.active_us, 150);
        assert_eq!(s.peak_parallel, 2);
    }

    #[test]
    fn three_messages_three_sources() {
        let mut engine = TimingEngine::default();

        let key = observe(&mut engine, 1, vec![event(Source::Lan, 0, 100)]);

        observe(&mut engine, 1, vec![event(Source::Usb, 20, 80)]);

        observe(&mut engine, 1, vec![event(Source::Ssd, 40, 60)]);

        let s = engine.snapshot(&key).unwrap();

        assert_eq!(s.all_sources_overlap_us, 20);
        assert_eq!(s.peak_parallel, 3);
    }

    #[test]
    fn out_of_order_messages() {
        let mut engine = TimingEngine::default();

        let key = observe(&mut engine, 1, vec![event(Source::Usb, 50, 150)]);

        observe(&mut engine, 1, vec![event(Source::Lan, 0, 100)]);

        assert_eq!(engine.snapshot(&key).unwrap().lan_usb_overlap_us, 50);
    }

    #[test]
    fn adjacent_reads_do_not_overlap() {
        let mut engine = TimingEngine::default();

        let key = observe(
            &mut engine,
            1,
            vec![event(Source::Lan, 0, 100), event(Source::Usb, 100, 200)],
        );

        let s = engine.snapshot(&key).unwrap();

        assert_eq!(s.parallel_us, 0);
        assert_eq!(s.peak_parallel, 1);
    }

    #[test]
    fn idle_gap_is_counted() {
        let mut engine = TimingEngine::default();

        let key = observe(
            &mut engine,
            1,
            vec![event(Source::Lan, 0, 100), event(Source::Usb, 200, 300)],
        );

        let s = engine.snapshot(&key).unwrap();

        assert_eq!(s.active_us, 200);
        assert_eq!(s.idle_us, 100);
    }

    #[test]
    fn same_source_parallelism() {
        let mut engine = TimingEngine::default();

        let key = observe(
            &mut engine,
            1,
            vec![event(Source::Lan, 0, 100), event(Source::Lan, 20, 80)],
        );

        let s = engine.snapshot(&key).unwrap();

        assert_eq!(s.peak_lan, 2);
        assert_eq!(s.parallel_us, 60);
    }

    #[test]
    fn sessions_are_isolated() {
        let mut engine = TimingEngine::default();

        let a = observe(&mut engine, 1, vec![event(Source::Lan, 0, 100)]);

        let b = observe(&mut engine, 2, vec![event(Source::Usb, 0, 100)]);

        assert_eq!(engine.snapshot(&a).unwrap().usb_active_us, 0);

        assert_eq!(engine.snapshot(&b).unwrap().lan_active_us, 0);
    }

    #[test]
    fn expired_intervals_are_removed() {
        let mut engine = TimingEngine::default();

        let key = observe(&mut engine, 1, vec![event(Source::Lan, 0, 100)]);

        observe(
            &mut engine,
            1,
            vec![event(Source::Usb, WINDOW_US + 100, WINDOW_US + 200)],
        );

        let s = engine.snapshot(&key).unwrap();

        assert_eq!(s.retained_intervals, 1);
        assert_eq!(s.lan_active_us, 0);
        assert_eq!(s.usb_active_us, 100);
    }

    #[test]
    fn interval_is_clipped_to_window() {
        let mut engine = TimingEngine::default();

        let key = observe(&mut engine, 1, vec![event(Source::Lan, 0, 1000)]);

        observe(
            &mut engine,
            1,
            vec![event(Source::Usb, WINDOW_US, WINDOW_US + 500)],
        );

        let s = engine.snapshot(&key).unwrap();

        assert_eq!(s.window_start_us, 500);
        assert_eq!(s.lan_active_us, 500);
        assert_eq!(s.observed_span_us, WINDOW_US);
    }

    #[test]
    fn interval_capacity_is_bounded() {
        let mut engine = TimingEngine::new(1, 2);

        let key = observe(
            &mut engine,
            1,
            vec![
                event(Source::Lan, 0, 100),
                event(Source::Lan, 100, 200),
                event(Source::Lan, 200, 300),
            ],
        );

        let s = engine.snapshot(&key).unwrap();

        assert_eq!(s.retained_intervals, 2);
        assert_eq!(s.dropped_intervals, 1);
        assert_eq!(s.active_us, 200);
    }

    #[test]
    fn session_capacity_is_bounded() {
        let mut engine = TimingEngine::new(1, 10);

        let old = observe(&mut engine, 1, vec![event(Source::Lan, 0, 100)]);

        observe(&mut engine, 2, vec![event(Source::Usb, 0, 100)]);

        assert_eq!(engine.len(), 1);
        assert_eq!(engine.evicted(), 1);
        assert!(engine.snapshot(&old).is_none());
    }

    #[test]
    fn invalid_timestamp_is_rejected() {
        let mut engine = TimingEngine::default();

        let mut e = event(Source::Lan, 0, 100);
        e.end_us = 50;

        let key = observe(&mut engine, 1, vec![e]);
        let s = engine.snapshot(&key).unwrap();

        assert_eq!(s.invalid_events, 1);
        assert_eq!(s.retained_intervals, 0);
    }

    #[test]
    fn failed_reads_are_excluded() {
        let mut engine = TimingEngine::default();

        let mut e = event(Source::Lan, 0, 100);
        e.ok = false;

        let key = observe(&mut engine, 1, vec![e]);

        assert_eq!(engine.snapshot(&key).unwrap().retained_intervals, 0);
    }

    #[test]
    fn snapshots_do_not_accumulate_twice() {
        let mut engine = TimingEngine::default();

        let key = observe(&mut engine, 1, vec![event(Source::Lan, 0, 100)]);

        assert_eq!(engine.snapshot(&key), engine.snapshot(&key));
    }

    #[test]
    fn empty_batch_preserves_history() {
        let mut engine = TimingEngine::default();

        let key = observe(&mut engine, 1, vec![event(Source::Lan, 0, 100)]);

        let before = engine.snapshot(&key);

        observe(&mut engine, 1, vec![]);

        assert_eq!(before, engine.snapshot(&key));
    }
}
