// SPDX-License-Identifier: GPL-3.0-or-later

use crate::telemetry_decode::{Batch, Meter};
use std::collections::BTreeMap;

pub const DEFAULT_SESSIONS: usize = 256;
pub const MAX_SESSIONS: usize = 1024;

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct SessionKey {
    pub archive: [u8; 16],
    pub root: Vec<u8>,
    pub session: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MeterDelta {
    pub usb_bytes: u64,
    pub lan_bytes: u64,
    pub reads: u64,
    pub micros: u64,
    pub peak_us: u64,
    pub slow_reads: u64,
    pub errors: u64,
}

#[derive(Debug, Clone, Default)]
pub struct SessionUpdate {
    pub new_session: bool,
    pub dropped_delta: u64,
    pub counter_reset: bool,
    pub meter: Option<MeterDelta>,
}

#[derive(Debug, Clone)]
struct Session {
    dropped: u64,
    meter: Option<Meter>,
    touched: u64,
}

pub struct SessionTracker {
    sessions: BTreeMap<SessionKey, Session>,
    capacity: usize,
    clock: u64,
    evicted: u64,
}

impl Default for SessionTracker {
    fn default() -> Self {
        Self::new(DEFAULT_SESSIONS)
    }
}

fn meter_reset(old: &Meter, new: &Meter) -> bool {
    new.usb_bytes < old.usb_bytes
        || new.lan_bytes < old.lan_bytes
        || new.reads < old.reads
        || new.micros < old.micros
        || new.slow_reads < old.slow_reads
        || new.errors < old.errors
        || new.peak_us < old.peak_us
}

fn meter_delta(old: &Meter, new: &Meter) -> MeterDelta {
    MeterDelta {
        usb_bytes: new.usb_bytes.saturating_sub(old.usb_bytes),
        lan_bytes: new.lan_bytes.saturating_sub(old.lan_bytes),
        reads: new.reads.saturating_sub(old.reads),
        micros: new.micros.saturating_sub(old.micros),
        peak_us: new.peak_us,
        slow_reads: new.slow_reads.saturating_sub(old.slow_reads),
        errors: new.errors.saturating_sub(old.errors),
    }
}

impl SessionTracker {
    pub fn new(capacity: usize) -> Self {
        Self {
            sessions: BTreeMap::new(),
            capacity: capacity.clamp(1, MAX_SESSIONS),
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

    pub fn observe(&mut self, batch: &Batch) -> SessionUpdate {
        let key = SessionKey {
            archive: batch.archive,
            root: batch.root.clone(),
            session: batch.session,
        };

        self.clock = self.clock.saturating_add(1);

        if let Some(state) = self.sessions.get_mut(&key) {
            let dropped_reset = batch.dropped < state.dropped;

            let mut result = SessionUpdate {
                new_session: false,
                dropped_delta: if dropped_reset {
                    0
                } else {
                    batch.dropped - state.dropped
                },
                counter_reset: dropped_reset,
                meter: None,
            };

            if let Some(new) = &batch.meter {
                if let Some(old) = &state.meter {
                    if meter_reset(old, new) {
                        result.counter_reset = true;
                    } else {
                        result.meter = Some(meter_delta(old, new));
                    }
                }

                state.meter = Some(new.clone());
            }

            state.dropped = batch.dropped;
            state.touched = self.clock;

            return result;
        }

        if self.sessions.len() >= self.capacity {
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

        self.sessions.insert(
            key,
            Session {
                dropped: batch.dropped,
                meter: batch.meter.clone(),
                touched: self.clock,
            },
        );

        SessionUpdate {
            new_session: true,
            ..SessionUpdate::default()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn meter(n: u64) -> Meter {
        Meter {
            usb_bytes: n,
            lan_bytes: n,
            reads: n,
            micros: n,
            peak_us: n,
            slow_reads: n,
            errors: n,
        }
    }

    fn batch(session: u64, n: u64) -> Batch {
        Batch {
            archive: [42; 16],
            session,
            dropped: n,
            root: b"fixture".to_vec(),
            volumes: BTreeMap::new(),
            events: Vec::new(),
            meter: Some(meter(n)),
            data_wait: None,
        }
    }

    #[test]
    fn first_sample_is_baseline() {
        let mut tracker = SessionTracker::default();
        let update = tracker.observe(&batch(1, 100));

        assert!(update.new_session);
        assert_eq!(update.dropped_delta, 0);
        assert!(update.meter.is_none());
    }

    #[test]
    fn cumulative_counters_use_difference() {
        let mut tracker = SessionTracker::default();

        tracker.observe(&batch(1, 100));
        let update = tracker.observe(&batch(1, 150));
        let delta = update.meter.unwrap();

        assert_eq!(delta.usb_bytes, 50);
        assert_eq!(delta.lan_bytes, 50);
        assert_eq!(delta.reads, 50);
        assert_eq!(delta.micros, 50);
        assert_eq!(delta.slow_reads, 50);
        assert_eq!(delta.errors, 50);
        assert_eq!(update.dropped_delta, 50);
        assert_eq!(delta.peak_us, 150);
    }

    #[test]
    fn identical_counters_are_not_counted_twice() {
        let mut tracker = SessionTracker::default();

        tracker.observe(&batch(1, 100));
        let update = tracker.observe(&batch(1, 100));

        assert_eq!(update.dropped_delta, 0);
        assert_eq!(update.meter.unwrap().usb_bytes, 0);
    }

    #[test]
    fn sessions_are_independent() {
        let mut tracker = SessionTracker::default();

        tracker.observe(&batch(1, 100));
        assert!(tracker.observe(&batch(2, 500)).new_session);

        let update = tracker.observe(&batch(1, 120));
        assert_eq!(update.meter.unwrap().reads, 20);
        assert_eq!(tracker.len(), 2);
    }

    #[test]
    fn archives_are_independent() {
        let mut tracker = SessionTracker::default();

        tracker.observe(&batch(1, 100));

        let mut other = batch(1, 100);
        other.archive = [43; 16];

        assert!(tracker.observe(&other).new_session);
        assert_eq!(tracker.len(), 2);
    }

    #[test]
    fn roots_are_independent() {
        let mut tracker = SessionTracker::default();

        tracker.observe(&batch(1, 100));

        let mut other = batch(1, 100);
        other.root = b"other".to_vec();

        assert!(tracker.observe(&other).new_session);
        assert_eq!(tracker.len(), 2);
    }

    #[test]
    fn reset_rebases_counters() {
        let mut tracker = SessionTracker::default();

        tracker.observe(&batch(1, 100));
        let reset = tracker.observe(&batch(1, 5));

        assert!(reset.counter_reset);
        assert!(reset.meter.is_none());
        assert_eq!(reset.dropped_delta, 0);

        let next = tracker.observe(&batch(1, 10));
        assert_eq!(next.meter.unwrap().reads, 5);
    }

    #[test]
    fn mtl1_does_not_destroy_meter_baseline() {
        let mut tracker = SessionTracker::default();

        tracker.observe(&batch(1, 100));

        let mut light = batch(1, 120);
        light.meter = None;

        assert!(tracker.observe(&light).meter.is_none());

        let update = tracker.observe(&batch(1, 150));
        assert_eq!(update.meter.unwrap().reads, 50);
    }

    #[test]
    fn first_mtl2_establishes_baseline() {
        let mut tracker = SessionTracker::default();

        let mut light = batch(1, 100);
        light.meter = None;

        tracker.observe(&light);
        assert!(tracker.observe(&batch(1, 120)).meter.is_none());

        let update = tracker.observe(&batch(1, 130));
        assert_eq!(update.meter.unwrap().reads, 10);
    }

    #[test]
    fn oldest_session_is_evicted() {
        let mut tracker = SessionTracker::new(2);

        tracker.observe(&batch(1, 100));
        tracker.observe(&batch(2, 100));
        tracker.observe(&batch(1, 110));
        tracker.observe(&batch(3, 100));

        assert_eq!(tracker.len(), 2);
        assert_eq!(tracker.evicted(), 1);
        assert!(tracker.observe(&batch(2, 200)).new_session);
    }

    #[test]
    fn capacity_is_bounded() {
        let mut tracker = SessionTracker::new(usize::MAX);

        for n in 0..MAX_SESSIONS as u64 + 10 {
            tracker.observe(&batch(n, 100));
        }

        assert_eq!(tracker.len(), MAX_SESSIONS);
        assert_eq!(tracker.evicted(), 10);
    }

    #[test]
    fn zero_capacity_is_clamped() {
        let mut tracker = SessionTracker::new(0);

        tracker.observe(&batch(1, 100));
        tracker.observe(&batch(2, 100));

        assert_eq!(tracker.len(), 1);
    }
}
