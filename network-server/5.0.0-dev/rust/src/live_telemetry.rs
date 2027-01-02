// SPDX-License-Identifier: GPL-3.0-or-later

use crate::config::TelemetryMode;
use crate::learning_blocks::BlockLearning;
use crate::learning_session::{SessionKey, SessionTracker, SessionUpdate};
use crate::learning_timing::{TimingEngine, TimingStats};
use crate::telemetry_decode::{self, Batch, Source};
use std::io;

#[derive(Debug, Clone, Default)]
pub struct SourceStats {
    pub reads: u64,
    pub bytes: u64,
    pub errors: u64,
    pub latency_sum_us: u64,
    pub latency_peak_us: u64,
}

impl SourceStats {
    pub fn average_latency_us(&self) -> Option<u64> {
        self.latency_sum_us.checked_div(self.reads)
    }
}

#[derive(Debug, Clone, Default)]
pub struct LiveStats {
    pub batches: u64,
    pub invalid_batches: u64,
    pub invalid_events: u64,
    pub mtl1_batches: u64,
    pub mtl2_batches: u64,
    pub dropped_events: u64,
    pub counter_resets: u64,
    pub stream_records: u64,
    pub stream_read_events: u64,
    pub stream_last_processed: Option<std::time::Instant>,
    pub(crate) usb_diagnostics: Vec<crate::control_stream::UsbDiagnostic>,
    pub lan: SourceStats,
    pub usb: SourceStats,
    pub ssd: SourceStats,
}

pub struct LiveTelemetry {
    mode: TelemetryMode,
    stats: LiveStats,
    sessions: SessionTracker,
    blocks: BlockLearning,
    timing: TimingEngine,
    ssd_plans: crate::ssd_plan_service::SsdPlanService,
    mode_policy: crate::mode_policy::ModePolicy,
    last_session: Option<SessionKey>,
    last_update: Option<SessionUpdate>,
    io_multi: bool,
    io_snapshot: Option<(crate::control_wire::IoSnapshot, std::time::Instant)>,
}

impl LiveTelemetry {
    pub fn new(mode: TelemetryMode) -> Self {
        Self {
            mode,
            stats: LiveStats::default(),
            sessions: SessionTracker::default(),
            blocks: BlockLearning::default(),
            timing: TimingEngine::default(),
            ssd_plans: Default::default(),
            mode_policy: Default::default(),
            last_session: None,
            last_update: None,
            io_multi:false,
            io_snapshot: None,
        }
    }

    pub fn stats(&self) -> &LiveStats {
        &self.stats
    }

    // KABOOM 10H2: bounded read-only learning summary.
    pub fn learning_summary(&self) -> serde_json::Value {
        let s = self.blocks.stats();

        serde_json::json!({
            "available": true,
            "enabled": self.mode.enabled(),
            "deep": self.mode.deep(),
            "learned_blocks": self.blocks.len(),
            "block_bytes": crate::learning_blocks::BLOCK_BYTES,
            "block_capacity": crate::learning_blocks::DEFAULT_BLOCKS,
            "batches": s.batches,
            "successful_events": s.successful_events,
            "failed_events": s.failed_events,
            "invalid_events": s.invalid_events,
            "observed_bytes": s.observed_bytes,
            "rejected_blocks": s.rejected_blocks,
            "tracked_sessions": self.sessions.len(),
            "evicted_sessions": self.sessions.evicted(),
            "runtime_mode": self.mode_policy.summary(
                std::time::Instant::now()
            ),
            "ssd_planner": self.ssd_plans.summary(
                self.mode, std::time::Instant::now()
            )
        })
    }

    pub fn learned_blocks(&self) -> usize {
        self.blocks.len()
    }

    pub fn last_update(&self) -> Option<&SessionUpdate> {
        self.last_update.as_ref()
    }

    // KABOOM 10H3: read-only timing snapshot.
    pub fn timing_summary(&self) -> serde_json::Value {
        let Some(t) = self.last_timing() else {
            return serde_json::json!({"available": false});
        };

        let data_wait = t.data_wait.map(|wait| {
            let s = wait.sample;

            serde_json::json!({
                "available": true,
                "mode": s.mode,
                "sample_us": s.sample_us,
                "received_age_ms": t.wait_received_age_ms,
                "dual_active": s.dual_active,
                "dual_wait_us": (
                    s.mode == 2 || s.dual_episodes != 0
                ).then_some(s.dual_wait_us),
                "dual_episodes": (
                    s.mode == 2 || s.dual_episodes != 0
                ).then_some(s.dual_episodes),
                "single_worker_wait_us": (
                    s.mode == 1 || s.single_reads != 0
                ).then_some(s.single_worker_wait_us),
                "single_reads": (
                    s.mode == 1 || s.single_reads != 0
                ).then_some(s.single_reads),
                "interval_us": wait.interval_us,
                "dual_interval_wait_us": wait.dual_interval_wait_us,
                "single_interval_wait_us": wait.single_interval_wait_us
            })
        });

        if t.observed_span_us == 0 {
            return serde_json::json!({
                "available": false,
                "data_wait": data_wait
            });
        }

        serde_json::json!({
            "available": true,
            "window_limit_us": crate::learning_timing::WINDOW_US,
            "data_wait": data_wait,
            "observed_span_us": t.observed_span_us,
            "active_us": t.active_us,
            "idle_us": t.idle_us,
            "parallel_us": t.parallel_us,
            "lan_active_us": t.lan_active_us,
            "usb_active_us": t.usb_active_us,
            "ssd_active_us": t.ssd_active_us,
            "lan_usb_overlap_us": t.lan_usb_overlap_us,
            "lan_ssd_overlap_us": t.lan_ssd_overlap_us,
            "usb_ssd_overlap_us": t.usb_ssd_overlap_us,
            "all_sources_overlap_us": t.all_sources_overlap_us,
            "peak_parallel": t.peak_parallel,
            "peak_lan": t.peak_lan,
            "peak_usb": t.peak_usb,
            "peak_ssd": t.peak_ssd,
            "retained_intervals": t.retained_intervals,
            "dropped_intervals": t.dropped_intervals,
            "invalid_events": t.invalid_events,
            "identified_events": t.identified_events,
            "grouped_windows": (t.identified_events != 0).then_some(t.grouped_windows),
            "queue_samples": t.queue_samples,
            "queue_average_us": t.queue_total_us.checked_div(t.queue_samples),
            "queue_peak_us": (t.queue_samples != 0).then_some(t.queue_peak_us),
            "peak_queued_windows": (t.depth_samples != 0).then_some(t.peak_queued_windows),
            "peak_claimed_windows": (t.depth_samples != 0).then_some(t.peak_claimed_windows)
        })
    }

    pub fn ssd_history(
        &mut self,
        key: &SessionKey,
        history: Option<crate::ssd_planner::ProfileHistory>,
    ) {
        if self.mode.enabled() {
            self.ssd_plans.install_history(key, history);
        }
    }

    pub fn ssd_desired_evidence(
        &self,
        key: &SessionKey,
        now: std::time::Instant,
    ) -> Option<crate::persistent_learning::DesiredEvidence> {
        if !self.mode.enabled() {
            return None;
        }

        self.ssd_plans.desired_evidence(key, now)
    }

    pub fn ssd_sync(
        &mut self,
        request: &crate::control_wire::SyncRequest<'_>,
        now: std::time::Instant,
    ) -> Option<u32> {
        // A saved desired map can be prepared with learning disabled.
        // Automatic capacity commands still respect the learning setting.
        let target = self.ssd_plans.sync(request, now);

        if self.mode.enabled() {
            target
        } else {
            None
        }
    }

    /// CONTROL decisions use actual shared-queue measurements.
    /// The SSD reservation service must also authorize the transition.
    pub fn runtime_mode_sync(
        &mut self,
        report: &crate::control_wire::SyncRequest<'_>,
        now: std::time::Instant,
        permit: bool,
    ) -> Option<u8> {
        let allowed = permit
            && self.ssd_plans.mode_transition_allowed(report, now);

        self.mode_policy.sync(
            report,
            self.mode.enabled(),
            allowed,
            now,
        )
    }

    pub fn ssd_reserve_shrink(
        &mut self,
        key: &SessionKey,
        sequence: u64,
        now: std::time::Instant,
    ) -> Option<std::time::Instant> {
        self.ssd_plans.reserve_shrink(key, sequence, now)
    }

    pub fn ssd_prepared_exchange(
        &mut self,
        key: &SessionKey,
        owner: std::net::IpAddr,
        request: &crate::control_wire::BuildRequest,
        rows: Option<Vec<crate::ssd_planner::Block>>,
        now: std::time::Instant,
    ) -> Option<Vec<u8>> {
        self.ssd_plans.prepared_exchange(
            key, owner, request, rows, now,
        )
    }

    pub fn ssd_page(
        &mut self,
        key: &SessionKey,
        start: u32,
        map_blocks: u32,
        now: std::time::Instant,
    ) -> Option<Vec<u8>> {
        if !self.mode.enabled() {
            return None;
        }

        self.ssd_plans.page(key, start, map_blocks, now)
    }

    pub fn last_timing(&self) -> Option<TimingStats> {
        self.timing.snapshot(self.last_session.as_ref()?)
    }

    /// Base I/O samples bypass learning and its event counters entirely.
    pub(crate) fn monitor_sample(&self) -> Option<(&crate::control_wire::IoSnapshot, bool)> {
        self.io_snapshot.as_ref().map(|(s, _)| (s, self.io_multi))
    }

    pub fn io_summary(&self) -> serde_json::Value {
        let Some((s, received)) = self.io_snapshot.as_ref() else {
            return serde_json::json!({"available": false});
        };
        let row = |index: usize| {
            if s.measured & (1 << index) == 0 {
                return serde_json::Value::Null;
            }
            let r = s.rows[index];
            serde_json::json!({
                "bytes": r.total.bytes, "reads": r.total.reads,
                "errors": r.total.errors, "latency_sum_us": r.total.latency_us,
                "latency_peak_us": (r.total.reads != 0).then_some(r.total.peak_us),
                "average_latency_us": r.total.latency_us.checked_div(r.total.reads),
                "interval_bytes": r.interval.bytes, "interval_reads": r.interval.reads,
                "interval_errors": r.interval.errors, "interval_latency_us": r.interval.latency_us
            })
        };
        let mut result=serde_json::json!({
            "available": true,
            "age_ms": received.elapsed().as_millis() as u64,
            "session": s.session.to_string(), "sample_us": s.sample_us,
            "span_us": s.span_us, "active_mode": s.active_mode,
            "usb_state": s.usb_state,
            "ssd_gate": crate::control_wire::ssd_gate_reason(s.ssd_gate),
            "lan": row(0), "usb": row(1)
        });
        if self.io_multi {
            result["usb2"]=row(2);
            result["source_layout"]=serde_json::json!("lan_usb1_usb2");
            result.as_object_mut().unwrap().remove("ssd_gate");
        }else{result["ssd"]=row(2);}
        result
    }

    pub fn process(&mut self, payload: &[u8]) -> io::Result<()> {
        if payload.starts_with(crate::control_stream::USB_DIAGNOSTIC_MAGIC) {
            let d=crate::control_stream::UsbDiagnostic::decode_internal(payload).map_err(|error|{
                self.stats.invalid_batches=self.stats.invalid_batches.saturating_add(1);
                error
            })?;
            let diagnostics=&mut self.stats.usb_diagnostics;
            // MTS2 periodically repeats the immutable first observation:
            // a dropped queue item can be recovered without an ACK.
            if !diagnostics.iter().any(|previous|previous.same_observation(&d)) {
                if diagnostics.len()>=crate::control_stream::USB_DIAGNOSTIC_LIMIT {
                    diagnostics.remove(0);
                }
                diagnostics.push(d);
            }
            return Ok(());
        }
        if crate::control_wire::is_io_snapshot(payload) {
            let Some(sample) = crate::control_wire::IoSnapshot::decode(payload) else {
                self.stats.invalid_batches = self.stats.invalid_batches.saturating_add(1);
                return Err(io::Error::new(io::ErrorKind::InvalidData, "Invalid I/O snapshot"));
            };
            // Do not refresh stale/duplicate samples in the same reported session.
            if self.io_snapshot.as_ref().is_some_and(|(previous, _)| {
                previous.session == sample.session && previous.archive == sample.archive
                    && previous.sample_us >= sample.sample_us
            }) {
                return Ok(());
            }
            self.io_multi=payload.starts_with(b"MIO3");
            self.io_snapshot = Some((sample, std::time::Instant::now()));
            return Ok(());
        }

        let batch = match telemetry_decode::decode(payload) {
            Ok(batch) => batch,
            Err(error) => {
                self.stats.invalid_batches = self.stats.invalid_batches.saturating_add(1);

                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("Telemetry decode: {error:?}"),
                ));
            }
        };

        if payload.starts_with(b"MTS3") {
            self.stats.stream_records = self.stats.stream_records.saturating_add(1);
            self.stats.stream_read_events = self.stats.stream_read_events
                .saturating_add(batch.events.len() as u64);
            self.stats.stream_last_processed = Some(std::time::Instant::now());
        }
        self.observe(&batch);

        Ok(())
    }

    fn observe(&mut self, batch: &Batch) {
        self.stats.batches = self.stats.batches.saturating_add(1);

        if batch.meter.is_some() {
            self.stats.mtl2_batches = self.stats.mtl2_batches.saturating_add(1);
        } else {
            self.stats.mtl1_batches = self.stats.mtl1_batches.saturating_add(1);
        }

        let update = self.sessions.observe(batch);

        self.stats.dropped_events = self
            .stats
            .dropped_events
            .saturating_add(update.dropped_delta);

        if update.counter_reset {
            self.stats.counter_resets = self.stats.counter_resets.saturating_add(1);
        }

        self.last_update = Some(update);

        for event in &batch.events {
            if event.length == 0
                || event.offset.checked_add(u64::from(event.length)).is_none()
                || !batch.volumes.contains_key(&event.volume)
            {
                self.stats.invalid_events = self.stats.invalid_events.saturating_add(1);
                continue;
            }

            let row = match event.source {
                Source::Lan => &mut self.stats.lan,
                Source::Usb => &mut self.stats.usb,
                Source::Ssd => &mut self.stats.ssd,
            };

            if !event.ok {
                row.errors = row.errors.saturating_add(1);
                continue;
            }

            row.reads = row.reads.saturating_add(1);

            row.bytes = row.bytes.saturating_add(u64::from(event.length));

            row.latency_sum_us = row
                .latency_sum_us
                .saturating_add(u64::from(event.latency_us));

            row.latency_peak_us = row.latency_peak_us.max(u64::from(event.latency_us));
        }

        self.blocks.observe(self.mode, batch);

        let now = std::time::Instant::now();

        self.mode_policy.observe(batch, now);

        self.ssd_plans.observe(
            self.mode, batch, now
        );

        // Live timing is independent of persistent learning.
        self.last_session = self.timing.observe(TelemetryMode::DeepLearn, batch);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::telemetry_decode::Event;
    use std::collections::BTreeMap;

    fn batch(source: Source) -> Batch {
        Batch {
            archive: [42; 16],
            session: 1,
            dropped: 0,
            root: b"fixture".to_vec(),
            volumes: BTreeMap::from([(1, b"data.pak".to_vec())]),
            events: vec![Event {
                end_us: 1000,
                offset: 0,
                length: 262144,
                latency_us: 200,
                volume: 1,
                source,
                ok: true,
                timing: None,
            }],
            meter: None,
            data_wait: None,
        }
    }

    fn wire_batch() -> Vec<u8> {
        let mut out = Vec::new();

        out.extend_from_slice(b"MTL1");
        out.extend_from_slice(&[42; 16]);
        out.extend_from_slice(&1u64.to_be_bytes());
        out.extend_from_slice(&0u64.to_be_bytes());
        out.extend_from_slice(&4u16.to_be_bytes());
        out.extend_from_slice(&1u16.to_be_bytes());
        out.extend_from_slice(b"root");

        out.push(1);
        out.extend_from_slice(&1u16.to_be_bytes());
        out.push(8);
        out.extend_from_slice(b"data.pak");

        out.extend_from_slice(&1000u64.to_be_bytes());
        out.extend_from_slice(&0u64.to_be_bytes());
        out.extend_from_slice(&262144u32.to_be_bytes());
        out.extend_from_slice(&200u32.to_be_bytes());
        out.extend_from_slice(&1u16.to_be_bytes());
        out.push(2);
        out.push(1);

        out
    }

    #[test]
    fn usb_diagnostic_deduplicates_without_read_or_learning_events() {
        let mut live=LiveTelemetry::new(TelemetryMode::Off);
        let payload=crate::control_stream::tests::diagnostic_internal();
        live.process(&payload).unwrap();
        live.process(&payload).unwrap();
        assert_eq!(live.stats().usb_diagnostics.len(),1);
        assert_eq!(live.stats().usb.reads,0);
        assert_eq!(live.stats().usb.errors,0);
        assert_eq!(live.stats().batches,0);
        assert_eq!(live.learned_blocks(),0);
    }

    #[test]
    fn base_io_snapshot_is_independent_of_learning() {
        use crate::control_wire::{IoCounters, IoRow, IoSnapshot};
        let mut engine = LiveTelemetry::new(TelemetryMode::Off);
        let counters = IoCounters {
            bytes: 1024, reads: 1, errors: 0, latency_us: 50, peak_us: 50,
        };
        let row = IoRow::from_totals(IoCounters::default(), counters).unwrap();
        let sample = IoSnapshot {
            archive: [42; 16], session: 1000, sample_us: 1_000_001,
            span_us: 1_000_000, active_mode: 1, usb_state: 0,
            measured: 7, ssd_gate: crate::control_wire::SSD_GATE_WORKER_NOT_READY, rows: [row, IoRow::default(), IoRow::default()],
        };
        let bytes = sample.encode().unwrap();
        engine.process(&bytes).unwrap();
        assert_eq!(engine.io_summary()["lan"]["interval_bytes"], 1024);
        assert_eq!(engine.io_summary()["span_us"], 1_000_000);
        assert_eq!(engine.io_summary()["ssd_gate"], "copy_worker_not_ready");
        assert_eq!(engine.stats().batches, 0);
        assert_eq!(engine.learned_blocks(), 0);
        let received = engine.io_snapshot.as_ref().unwrap().1;
        engine.process(&bytes).unwrap();
        assert_eq!(engine.io_snapshot.as_ref().unwrap().1, received);
        // MIO2 byte 47 is a real SSD prerequisite, not reserved padding.
        // Confirm that value 1 is legitimate before testing an invalid code.
        let mut disabled = sample;
        disabled.sample_us += 1_000_000;
        disabled.ssd_gate = crate::control_wire::SSD_GATE_DISABLED;
        let bytes = disabled.encode().unwrap();
        engine.process(&bytes).unwrap();
        assert_eq!(engine.io_summary()["ssd_gate"], "ssd_assist_disabled");

        let received = engine.io_snapshot.as_ref().unwrap().1;
        let mut malformed = bytes;
        malformed[47] = u8::MAX;
        assert!(engine.process(&malformed).is_err());
        assert_eq!(engine.stats().invalid_batches, 1);
        assert_eq!(engine.io_snapshot.as_ref().unwrap().1, received);
        assert_eq!(engine.io_summary()["ssd_gate"], "ssd_assist_disabled");
    }

    #[test]
    fn monitor_works_with_learning_off() {
        let mut engine = LiveTelemetry::new(TelemetryMode::Off);

        engine.observe(&batch(Source::Usb));

        assert_eq!(engine.stats().usb.reads, 1);
        assert_eq!(engine.stats().usb.bytes, 262144);
        assert_eq!(engine.learned_blocks(), 0);
        assert!(engine.last_timing().is_some());
    }

    #[test]
    fn learning_summary_reports_real_counters() {
        let mut engine = LiveTelemetry::new(TelemetryMode::Learn);

        let empty = engine.learning_summary();
        assert_eq!(empty["learned_blocks"], 0);
        assert_eq!(empty["observed_bytes"], 0);

        engine.observe(&batch(Source::Usb));

        let s = engine.learning_summary();
        assert_eq!(s["available"], true);
        assert_eq!(s["enabled"], true);
        assert_eq!(s["deep"], false);
        assert_eq!(s["learned_blocks"], 1);
        assert_eq!(s["successful_events"], 1);
        assert_eq!(s["observed_bytes"], 262144);
        assert_eq!(s["tracked_sessions"], 1);
        assert_eq!(s, engine.learning_summary());
    }

    #[test]
    fn learning_summary_off_preserves_monitoring() {
        let mut engine = LiveTelemetry::new(TelemetryMode::Off);

        engine.observe(&batch(Source::Lan));

        let s = engine.learning_summary();
        assert_eq!(s["enabled"], false);
        assert_eq!(s["learned_blocks"], 0);
        assert_eq!(s["batches"], 0);
        assert_eq!(s["tracked_sessions"], 1);
        assert_eq!(engine.stats().lan.reads, 1);
    }

    #[test]
    fn learn_collects_blocks() {
        let mut engine = LiveTelemetry::new(TelemetryMode::Learn);

        engine.observe(&batch(Source::Usb));

        assert_eq!(engine.learned_blocks(), 1);
    }

    #[test]
    fn all_sources_are_independent() {
        let mut engine = LiveTelemetry::new(TelemetryMode::Off);

        for source in [Source::Lan, Source::Usb, Source::Ssd] {
            engine.observe(&batch(source));
        }

        assert_eq!(engine.stats().lan.reads, 1);
        assert_eq!(engine.stats().usb.reads, 1);
        assert_eq!(engine.stats().ssd.reads, 1);
    }

    #[test]
    fn failed_reads_are_separate() {
        let mut engine = LiveTelemetry::new(TelemetryMode::Off);

        let mut b = batch(Source::Usb);
        b.events[0].ok = false;

        engine.observe(&b);

        assert_eq!(engine.stats().usb.errors, 1);
        assert_eq!(engine.stats().usb.reads, 0);
        assert_eq!(engine.stats().usb.bytes, 0);
    }

    #[test]
    fn latency_is_calculated_on_server() {
        let mut engine = LiveTelemetry::new(TelemetryMode::Off);

        let mut b = batch(Source::Usb);

        engine.observe(&b);

        b.events[0].latency_us = 400;
        engine.observe(&b);

        assert_eq!(engine.stats().usb.average_latency_us(), Some(300));

        assert_eq!(engine.stats().usb.latency_peak_us, 400);
    }

    #[test]
    fn timing_summary_reports_observed_overlap() {
        let mut engine = LiveTelemetry::new(TelemetryMode::Off);

        assert_eq!(engine.timing_summary()["available"], false);

        engine.observe(&batch(Source::Lan));
        engine.observe(&batch(Source::Usb));

        let s = engine.timing_summary();

        assert_eq!(s["available"], true);
        assert_eq!(s["observed_span_us"], 200);
        assert_eq!(s["active_us"], 200);
        assert_eq!(s["idle_us"], 0);
        assert_eq!(s["parallel_us"], 200);
        assert_eq!(s["lan_usb_overlap_us"], 200);
        assert_eq!(s["peak_parallel"], 2);
        assert_eq!(s["ssd_active_us"], 0);
        assert_eq!(s, engine.timing_summary());
        assert_eq!(engine.learned_blocks(), 0);
    }

    #[test]
    fn continuous_timing_crosses_batches() {
        let mut engine = LiveTelemetry::new(TelemetryMode::Off);

        engine.observe(&batch(Source::Lan));
        engine.observe(&batch(Source::Usb));

        let timing = engine.last_timing().unwrap();

        assert_eq!(timing.lan_usb_overlap_us, 200);
        assert_eq!(timing.peak_parallel, 2);
    }

    #[test]
    fn malformed_payload_is_rejected() {
        let mut engine = LiveTelemetry::new(TelemetryMode::Off);

        assert!(engine.process(b"invalid").is_err());
        assert_eq!(engine.stats().invalid_batches, 1);
        assert_eq!(engine.stats().batches, 0);
    }

    #[test]
    fn real_wire_format_reaches_monitor() {
        let mut engine = LiveTelemetry::new(TelemetryMode::Learn);

        engine.process(&wire_batch()).unwrap();

        assert_eq!(engine.stats().mtl1_batches, 1);
        assert_eq!(engine.stats().usb.bytes, 262144);
        assert_eq!(engine.learned_blocks(), 1);
    }

    #[test]
    fn dropped_counters_use_session_delta() {
        let mut engine = LiveTelemetry::new(TelemetryMode::Off);

        let mut b = batch(Source::Usb);

        b.dropped = 100;
        engine.observe(&b);

        b.dropped = 105;
        engine.observe(&b);

        assert_eq!(engine.stats().dropped_events, 5);
    }

    #[test]
    fn invalid_event_is_not_counted_as_read() {
        let mut engine = LiveTelemetry::new(TelemetryMode::Off);

        let mut b = batch(Source::Usb);
        b.events[0].length = 0;

        engine.observe(&b);

        assert_eq!(engine.stats().invalid_events, 1);
        assert_eq!(engine.stats().usb.reads, 0);
    }
}
