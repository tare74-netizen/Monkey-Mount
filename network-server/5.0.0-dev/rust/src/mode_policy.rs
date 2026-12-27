// SPDX-License-Identifier: GPL-3.0-or-later
//! Conservative runtime reader-mode policy.
//!
//! Only the shared-queue wall-clock starvation counter is comparable
//! across runtime Single and Dual. Legacy Single summed worker times
//! never participate in these decisions.

use crate::control_wire::{
    SyncRequest, CMD_SINGLE, CMD_DUAL,
};
use crate::learning_session::SessionKey;
use crate::telemetry_decode::{Batch, DataWaitSample, Source};

use std::collections::BTreeMap;
use std::time::{Duration, Instant};

const MAX_SESSIONS: usize = 64;
const RETENTION: Duration = Duration::from_secs(600);
const ACTIVE_TIMEOUT: Duration = Duration::from_secs(5);

const SETTLE: Duration = Duration::from_secs(3);
const SINGLE_GRACE: Duration = Duration::from_secs(8);
const SAMPLE_FRESH: Duration = Duration::from_secs(5);
const MAX_RECEIVE_GAP: Duration = Duration::from_secs(4);

const TRIAL_COOLDOWN: Duration = Duration::from_secs(300);
const RETURN_RETRY: Duration = Duration::from_secs(10);

const MIN_INTERVAL_US: u64 = 250_000;
const MAX_INTERVAL_US: u64 = 3_000_000;

const TRIAL_WINDOW_US: u64 = 30_000_000;
const MAX_WINDOW_US: u64 = 45_000_000;

const MIN_LAN_BYTES: u64 = 64 * 1024 * 1024;
const MIN_USB_BYTES: u64 = 4 * 1024 * 1024;

const MAX_USB_SHARE_PERMILLE: u64 = 150;
const MAX_TRIAL_WAIT_PERMILLE: u64 = 5;

const RETURN_WAIT_PERMILLE: u64 = 20;
const SEVERE_WAIT_PERMILLE: u64 = 200;
const RETURN_INTERVALS: u8 = 3;

fn ratio(numerator: u64, denominator: u64) -> Option<u64> {
    if denominator == 0 {
        return None;
    }

    u64::try_from(
        u128::from(numerator) * 1000 / u128::from(denominator)
    ).ok()
}

fn key(r: &SyncRequest<'_>) -> SessionKey {
    SessionKey {
        archive: r.archive,
        root: r.root.to_vec(),
        session: r.session,
    }
}

/// 1/3 identifies Single using a parked FREE USB reader.
/// A conventional Single mount has no eligible parked reader.
fn eligible_mode(r: &SyncRequest<'_>) -> u8 {
    if !matches!(r.learning_mode, 1 | 2)
        || r.build_done != 0
        || r.build_total != 0
    {
        return 0;
    }

    match (r.active_mode, r.usb_state) {
        (2, 2) => 2,
        (1, 3) => 1,
        _ => 0,
    }
}

#[derive(Default)]
struct Evidence {
    first_us: u64,
    last: Option<(DataWaitSample, Instant)>,

    span_us: u64,
    waited_us: u64,

    lan_bytes: u64,
    usb_bytes: u64,

    lan_errors: u64,
    usb_errors: u64,

    bad_intervals: u8,
}

impl Evidence {
    fn seed(&mut self, sample: DataWaitSample, now: Instant) {
        *self = Self::default();

        if sample.mode == 2 && sample.sample_us != 0 {
            self.first_us = sample.sample_us;
            self.last = Some((sample, now));
        }
    }

    fn observe(
        &mut self,
        mode: u8,
        batch: &Batch,
        now: Instant,
    ) {
        if let Some(sample) = batch.data_wait {
            if sample.mode != 2 || sample.sample_us == 0 {
                *self = Self::default();
                return;
            }

            let Some((previous, received)) = self.last else {
                self.seed(sample, now);
                return;
            };

            if sample.sample_us == previous.sample_us
                && sample == previous
            {
                // Duplicate samples do not increase evidence.
                return;
            }

            let Some(interval) = sample.sample_us
                .checked_sub(previous.sample_us)
            else {
                self.seed(sample, now);
                return;
            };

            let Some(wait) = sample.dual_wait_us
                .checked_sub(previous.dual_wait_us)
            else {
                self.seed(sample, now);
                return;
            };

            if !(MIN_INTERVAL_US..=MAX_INTERVAL_US).contains(&interval)
                || wait > interval
                || sample.dual_episodes < previous.dual_episodes
                || now.saturating_duration_since(received)
                    > MAX_RECEIVE_GAP
            {
                self.seed(sample, now);
                return;
            }

            if mode == 2
                && self.span_us.saturating_add(interval)
                    > MAX_WINDOW_US
            {
                self.seed(sample, now);
                return;
            }

            self.last = Some((sample, now));

            self.span_us = self.span_us.saturating_add(interval);
            self.waited_us = self.waited_us.saturating_add(wait);

            let pressure = ratio(wait, interval);

            self.bad_intervals = match pressure {
                Some(p) if p >= SEVERE_WAIT_PERMILLE => {
                    RETURN_INTERVALS
                }

                Some(p) if p >= RETURN_WAIT_PERMILLE => {
                    self.bad_intervals.saturating_add(1)
                }

                _ => 0,
            };
        }

        let Some((_, received)) = self.last else {
            return;
        };

        if now.saturating_duration_since(received) > SAMPLE_FRESH {
            return;
        }

        // Count delivered data, not summed request durations.
        // Combined USB windows may have a shared request ID,
        // but each successful window supplies its own bytes.
        for event in &batch.events {
            if event.length == 0
                || event.end_us <= self.first_us
                || !batch.volumes.contains_key(&event.volume)
            {
                continue;
            }

            match (event.source, event.ok) {
                (Source::Lan, true) => {
                    self.lan_bytes = self.lan_bytes
                        .saturating_add(u64::from(event.length));
                }

                (Source::Usb, true) => {
                    self.usb_bytes = self.usb_bytes
                        .saturating_add(u64::from(event.length));
                }

                (Source::Lan, false) => {
                    self.lan_errors =
                        self.lan_errors.saturating_add(1);
                }

                (Source::Usb, false) => {
                    self.usb_errors =
                        self.usb_errors.saturating_add(1);
                }

                // SSD data remains valid but does not demonstrate
                // the relative contribution of LAN and USB.
                (Source::Ssd, _) => {}
            }
        }
    }

    fn fresh(&self, now: Instant) -> bool {
        self.last.is_some_and(|(_, received)| {
            now.saturating_duration_since(received) <= SAMPLE_FRESH
        })
    }

    fn usb_share(&self) -> Option<u64> {
        ratio(
            self.usb_bytes,
            self.lan_bytes.saturating_add(self.usb_bytes),
        )
    }

    fn wait_share(&self) -> Option<u64> {
        ratio(self.waited_us, self.span_us)
    }

    fn trial_ready(&self, now: Instant) -> bool {
        self.fresh(now)
            && self.span_us >= TRIAL_WINDOW_US
            && self.lan_bytes >= MIN_LAN_BYTES
            && self.usb_bytes >= MIN_USB_BYTES
            && self.lan_errors == 0
            && self.usb_errors == 0
            && self.usb_share().is_some_and(|p| {
                p <= MAX_USB_SHARE_PERMILLE
            })
            && self.wait_share().is_some_and(|p| {
                p <= MAX_TRIAL_WAIT_PERMILLE
            })
    }
}

struct Session {
    sequence: u64,
    touched: Instant,

    mode: u8,
    mode_since: Instant,

    last_trial: Option<Instant>,
    last_return: Option<Instant>,
    dropped: Option<u64>,

    evidence: Evidence,
    reason: &'static str,
}

impl Session {
    fn new(now: Instant) -> Self {
        Self {
            sequence: 0,
            touched: now,
            mode: 0,
            mode_since: now,
            last_trial: None,
            last_return: None,
            dropped: None,
            evidence: Evidence::default(),
            reason: "waiting_for_measurement",
        }
    }

    fn reset_evidence(&mut self) {
        self.evidence = Evidence::default();
        self.dropped = None;
    }

    fn trial_allowed(&self, now: Instant) -> bool {
        self.last_trial.is_none_or(|last| {
            now.saturating_duration_since(last) >= TRIAL_COOLDOWN
        })
    }

    fn return_allowed(&self, now: Instant) -> bool {
        self.last_return.is_none_or(|last| {
            now.saturating_duration_since(last) >= RETURN_RETRY
        })
    }
}

#[derive(Default)]
pub struct ModePolicy {
    sessions: BTreeMap<SessionKey, Session>,
    latest: Option<SessionKey>,
}

impl ModePolicy {
    pub fn observe(&mut self, batch: &Batch, now: Instant) {
        let k = SessionKey {
            archive: batch.archive,
            root: batch.root.clone(),
            session: batch.session,
        };

        let Some(s) = self.sessions.get_mut(&k) else {
            return;
        };

        if !matches!(s.mode, 1 | 2)
            || now.saturating_duration_since(s.touched)
                >= ACTIVE_TIMEOUT
            || now.saturating_duration_since(s.mode_since) < SETTLE
        {
            return;
        }

        if s.dropped.is_some_and(|previous| {
            previous != batch.dropped
        }) {
            // Lost event evidence is not treated as zero traffic.
            s.reset_evidence();
            s.dropped = Some(batch.dropped);

            if let Some(sample) = batch.data_wait {
                s.evidence.seed(sample, now);
            }

            return;
        }

        s.dropped = Some(batch.dropped);
        s.evidence.observe(s.mode, batch, now);
    }

    /// Returns an intention, not a claim that the console changed mode.
    /// The CONTROL registry must still authorize the exact report.
    pub fn sync(
        &mut self,
        r: &SyncRequest<'_>,
        enabled: bool,
        permit: bool,
        now: Instant,
    ) -> Option<u8> {
        let k = key(r);

        self.sessions.retain(|_, s| {
            now.saturating_duration_since(s.touched) < RETENTION
        });

        if !self.sessions.contains_key(&k)
            && self.sessions.len() >= MAX_SESSIONS
        {
            let victim = self.sessions.iter()
                .filter(|(_, s)| {
                    now.saturating_duration_since(s.touched)
                        >= ACTIVE_TIMEOUT
                })
                .min_by_key(|(_, s)| s.touched)
                .map(|(k, _)| k.clone());

            self.sessions.remove(&victim?);
        }

        self.latest = Some(k.clone());

        let s = self.sessions.entry(k)
            .or_insert_with(|| Session::new(now));

        if r.sequence <= s.sequence {
            return None;
        }

        let mode = eligible_mode(r);
        let old_mode = s.mode;

        if mode != old_mode
            || now.saturating_duration_since(s.touched)
                >= ACTIVE_TIMEOUT
        {
            if old_mode == 1 && mode == 2 {
                // A new trial cannot follow immediately after
                // either a commanded or a local safety restoration.
                s.last_trial = Some(now);
            }

            s.mode = mode;
            s.mode_since = now;
            s.reset_evidence();
        }

        s.sequence = r.sequence;
        s.touched = now;

        if mode == 0 {
            s.reason = "not_eligible_or_usb_reserved";
            return None;
        }

        if !enabled {
            s.reset_evidence();

            if mode == 1 && permit && s.return_allowed(now) {
                s.last_return = Some(now);
                s.last_trial = Some(now);
                s.reason = "return_dual_learning_off";
                return Some(CMD_DUAL);
            }

            s.reason = "learning_off";
            return None;
        }

        if mode == 1 {
            let reason = if s.evidence.lan_errors != 0 {
                Some("return_dual_lan_error")
            } else if s.evidence.bad_intervals >= RETURN_INTERVALS {
                Some("return_dual_starvation")
            } else if now.saturating_duration_since(s.mode_since)
                    >= SINGLE_GRACE
                && !s.evidence.fresh(now)
            {
                Some("return_dual_stale_measurement")
            } else {
                None
            };

            if let Some(reason) = reason {
                s.reason = reason;

                if permit && s.return_allowed(now) {
                    s.last_return = Some(now);
                    s.last_trial = Some(now);
                    return Some(CMD_DUAL);
                }

                return None;
            }

            s.reason = "monitoring_single";
            return None;
        }

        if !permit {
            s.reason = "control_operation_has_priority";
            return None;
        }

        if !s.trial_allowed(now) {
            s.reason = "single_trial_cooldown";
            return None;
        }

        if !s.evidence.trial_ready(now) {
            s.reason = "observing_dual";
            return None;
        }

        s.last_trial = Some(now);
        s.reason = "single_trial_low_usb_contribution";

        Some(CMD_SINGLE)
    }

    pub fn summary(&self, now: Instant) -> serde_json::Value {
        let Some(s) = self.latest.as_ref()
            .and_then(|k| self.sessions.get(k))
        else {
            return serde_json::json!({
                "available": false,
                "reason": "waiting_for_control"
            });
        };

        if now.saturating_duration_since(s.touched)
            >= ACTIVE_TIMEOUT
        {
            return serde_json::json!({
                "available": false,
                "reason": "control_stale"
            });
        }

        let fresh = s.evidence.fresh(now);

        serde_json::json!({
            "available": true,
            "reported_mode": (s.mode != 0).then_some(s.mode),
            "reason": s.reason,
            "measurement_fresh": fresh,
            "observed_us": fresh.then_some(s.evidence.span_us),
            "wait_us": fresh.then_some(s.evidence.waited_us),
            "wait_permille": if fresh {
                s.evidence.wait_share()
            } else {
                None
            },
            "lan_bytes": fresh.then_some(s.evidence.lan_bytes),
            "usb_bytes": fresh.then_some(s.evidence.usb_bytes),
            "usb_share_permille": if fresh {
                s.evidence.usb_share()
            } else {
                None
            },
            "trial_allowed": s.trial_allowed(now)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::telemetry_decode::Event;

    fn report(
        sequence: u64,
        mode: u8,
        usb: u8,
    ) -> SyncRequest<'static> {
        SyncRequest {
            archive: [7; 16],
            session: 11,
            sequence,
            ack_id: 0,
            ack_state: 0,
            active_mode: mode,
            usb_state: usb,
            learning_mode: 1,
            used_blocks: 0,
            min_mib: 64,
            target_mib: 64,
            max_mib: 64,
            free_bytes: 1024 * 1024 * 1024,
            build_done: 0,
            build_total: 0,
            root: b"fixture",
        }
    }

    fn batch(tick: u64, wait: u64) -> Batch {
        let event = |source, length| Event {
            end_us: tick * 1_000_000 - 100,
            offset: 0,
            length,
            latency_us: 100,
            volume: 1,
            source,
            ok: true,
            timing: None,
        };

        Batch {
            archive: [7; 16],
            session: 11,
            dropped: 0,
            root: b"fixture".to_vec(),
            volumes: BTreeMap::from([
                (1, b"data.pak".to_vec())
            ]),
            events: vec![
                event(Source::Lan, 4 * 1024 * 1024),
                event(Source::Usb, 256 * 1024),
            ],
            meter: None,
            data_wait: Some(DataWaitSample {
                sample_us: tick * 1_000_000,
                mode: 2,
                dual_wait_us: wait,
                dual_episodes: u64::from(wait != 0),
                dual_active: false,
                single_worker_wait_us: 0,
                single_reads: 0,
            }),
        }
    }

    #[test]
    fn auto_single_requires_sustained_measured_evidence() {
        let start = Instant::now();

        let mut p = ModePolicy::default();

        assert_eq!(
            p.sync(&report(1, 2, 2), true, true, start),
            None
        );

        let mut commands = Vec::new();

        for tick in 1..=35 {
            let now = start + Duration::from_secs(tick);

            p.observe(&batch(tick, 0), now);

            if let Some(command) = p.sync(
                &report(tick + 1, 2, 2), true, true, now
            ) {
                commands.push((tick, command));
            }
        }

        assert_eq!(commands.len(), 1);
        assert!(commands[0].0 >= 30);
        assert_eq!(commands[0].1, CMD_SINGLE);
    }

    #[test]
    fn auto_never_uses_legacy_single_wait_counters() {
        let start = Instant::now();
        let mut p = ModePolicy::default();

        p.sync(&report(1, 2, 2), true, true, start);

        for tick in 1..=50 {
            let now = start + Duration::from_secs(tick);
            let mut b = batch(tick, 0);

            b.data_wait.as_mut().unwrap().mode = 1;

            p.observe(&b, now);

            assert_eq!(
                p.sync(
                    &report(tick + 1, 2, 2),
                    true, true, now,
                ),
                None
            );
        }
    }

    #[test]
    fn auto_returns_dual_and_prevents_oscillation() {
        let start = Instant::now();
        let mut p = ModePolicy::default();

        p.sync(&report(1, 1, 3), true, true, start);

        let mut returned = false;

        for tick in 1..=9 {
            let now = start + Duration::from_secs(tick);
            let mut b = batch(tick, tick * 50_000);

            b.events.retain(|e| e.source == Source::Lan);

            p.observe(&b, now);

            if p.sync(
                &report(tick + 1, 1, 3),
                true, true, now,
            ) == Some(CMD_DUAL) {
                returned = true;
            }
        }

        assert!(returned);

        p.sync(
            &report(11, 2, 2),
            true,
            true,
            start + Duration::from_secs(10),
        );

        for tick in 11..=55 {
            let now = start + Duration::from_secs(tick);

            p.observe(&batch(tick, 1_000_000), now);

            assert_eq!(
                p.sync(
                    &report(tick + 1, 2, 2),
                    true, true, now,
                ),
                None
            );
        }
    }

    #[test]
    fn auto_restores_dual_when_measurements_disappear() {
        let start = Instant::now();
        let mut p = ModePolicy::default();

        p.sync(&report(1, 1, 3), true, true, start);

        for tick in 1..8 {
            assert_eq!(
                p.sync(
                    &report(tick + 1, 1, 3),
                    true,
                    true,
                    start + Duration::from_secs(tick),
                ),
                None
            );
        }

        assert_eq!(
            p.sync(
                &report(9, 1, 3),
                true,
                true,
                start + Duration::from_secs(8),
            ),
            Some(CMD_DUAL)
        );
    }

    #[test]
    fn auto_does_not_override_active_control_operation() {
        let start = Instant::now();
        let mut p = ModePolicy::default();

        p.sync(&report(1, 2, 2), true, false, start);

        for tick in 1..=35 {
            let now = start + Duration::from_secs(tick);

            p.observe(&batch(tick, 0), now);

            assert_eq!(
                p.sync(
                    &report(tick + 1, 2, 2),
                    true, false, now,
                ),
                None
            );
        }

        assert_eq!(
            p.sync(
                &report(37, 2, 2),
                true, true,
                start + Duration::from_secs(36),
            ),
            Some(CMD_SINGLE)
        );
    }

    #[test]
    fn auto_rejects_build_and_normal_single_modes() {
        let now = Instant::now();

        let mut p = ModePolicy::default();

        assert_eq!(
            p.sync(&report(1, 2, 4), true, true, now),
            None
        );

        assert_eq!(
            p.sync(&report(2, 1, 0), true, true, now),
            None
        );

        let mut r = report(3, 2, 2);
        r.build_total = 10;

        assert_eq!(p.sync(&r, true, true, now), None);
    }

    #[test]
    fn auto_dropped_events_reset_trial_evidence() {
        let start = Instant::now();
        let mut p = ModePolicy::default();

        p.sync(&report(1, 2, 2), true, true, start);

        for tick in 1..=60 {
            let now = start + Duration::from_secs(tick);
            let mut b = batch(tick, 0);

            b.dropped = tick / 15;

            p.observe(&b, now);

            assert_eq!(
                p.sync(
                    &report(tick + 1, 2, 2),
                    true, true, now,
                ),
                None
            );
        }
    }

    #[test]
    fn auto_lan_error_restores_dual() {
        let start = Instant::now();
        let mut p = ModePolicy::default();

        p.sync(&report(1, 1, 3), true, true, start);

        for tick in 1..=3 {
            let now = start + Duration::from_secs(tick);

            p.observe(&batch(tick, 0), now);

            p.sync(
                &report(tick + 1, 1, 3),
                true, true, now,
            );
        }

        let now = start + Duration::from_secs(4);
        let mut b = batch(4, 0);

        b.events[0].ok = false;

        p.observe(&b, now);

        assert_eq!(
            p.sync(&report(5, 1, 3), true, true, now),
            Some(CMD_DUAL)
        );
    }
}
