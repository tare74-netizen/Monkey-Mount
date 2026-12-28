// SPDX-License-Identifier: GPL-3.0-or-later

use crate::config::Config;
use crate::live_telemetry::{LiveStats, SourceStats};
use crate::protocol::{OP_STATS, Request, STATUS_OK};
use crate::server_dispatch::ServerDispatcher;
use serde_json::{Value, json};
use std::io;

pub const MANAGEMENT_PORT: u16 = 18774;

fn source_state(source: &SourceStats) -> Value {
    json!({
        "reads": source.reads,
        "bytes": source.bytes,
        "errors": source.errors,
        "latency_sum_us": source.latency_sum_us,
        "latency_peak_us": source.latency_peak_us,
        "average_latency_us": source.average_latency_us()
    })
}

pub fn telemetry_state(live: Option<&LiveStats>) -> Value {
    match live {
        None => json!({
            "available": false
        }),
        Some(s) => json!({
            "available": true,
            "batches": s.batches,
            "invalid_batches": s.invalid_batches,
            "invalid_events": s.invalid_events,
            "mtl1_batches": s.mtl1_batches,
            "mtl2_batches": s.mtl2_batches,
            "dropped_events": s.dropped_events,
            "counter_resets": s.counter_resets,
            "stream_records": s.stream_records,
            "stream_read_events": s.stream_read_events,
            "usb_diagnostics": s.usb_diagnostics.iter().map(|d|d.summary()).collect::<Vec<_>>(),
            "stream_processed_age_ms": s.stream_last_processed
                .map(|t| t.elapsed().as_millis() as u64),
            "lan": source_state(&s.lan),
            "usb": source_state(&s.usb),
            "ssd": source_state(&s.ssd)
        }),
    }
}

pub fn snapshot(
    dispatcher: &ServerDispatcher,
    pending: &Config,
    live: Option<&LiveStats>,
) -> io::Result<Value> {
    snapshot_with_running(dispatcher, dispatcher.config(), pending, live)
}

pub fn snapshot_with_running(
    dispatcher: &ServerDispatcher,
    running: &Config,
    pending: &Config,
    live: Option<&LiveStats>,
) -> io::Result<Value> {
    let reply = dispatcher.execute(&Request {
        op: OP_STATS,
        id: 0,
        offset: 0,
        length: 0,
        payload: Vec::new(),
    });

    if reply.status != STATUS_OK {
        return Err(io::Error::other("Server statistics unavailable"));
    }

    let stats: Value = serde_json::from_slice(&reply.body).map_err(io::Error::other)?;

    Ok(json!({
        "version": crate::RELEASE_VERSION,
        "engine": "rust",
        "running": running,
        "settings": pending,
        "restart_required": running != pending,
        "stats": stats,
        "telemetry": telemetry_state(live)
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cache::RamCache;
    use crate::reader::ReadEngine;
    use std::sync::Arc;

    fn dispatcher() -> ServerDispatcher {
        let config = Config::default();

        let cache = Arc::new(RamCache::new(config.cache_bytes()));

        let engine = Arc::new(ReadEngine::new(cache));

        ServerDispatcher::new(config, engine).unwrap()
    }

    #[test]
    fn management_port_is_preserved() {
        assert_eq!(MANAGEMENT_PORT, 18774);
    }

    #[test]
    fn server_statistics_are_reused() {
        let d = dispatcher();

        d.stats().record_sent(1048576);

        let state = snapshot(&d, d.config(), None).unwrap();

        assert_eq!(state["stats"]["network_bytes"], 1048576);
        assert_eq!(state["engine"], "rust");
        assert_eq!(state["restart_required"], false);
    }

    #[test]
    fn pending_settings_are_separate() {
        let d = dispatcher();
        let mut pending = d.config().clone();

        pending.connections = 8;

        let state = snapshot(&d, &pending, None).unwrap();

        assert_eq!(state["running"]["connections"], 4);
        assert_eq!(state["settings"]["connections"], 8);
        assert_eq!(state["restart_required"], true);
    }

    #[test]
    fn unavailable_telemetry_is_explicit() {
        let state = telemetry_state(None);

        assert_eq!(state["available"], false);
        assert!(state.get("usb").is_none());
    }

    #[test]
    fn source_counters_are_independent() {
        let mut live = LiveStats::default();

        live.usb.reads = 2;
        live.usb.bytes = 524288;
        live.usb.latency_sum_us = 600;
        live.usb.latency_peak_us = 400;

        let state = telemetry_state(Some(&live));

        assert_eq!(state["available"], true);
        assert_eq!(state["usb"]["bytes"], 524288);
        assert_eq!(state["usb"]["average_latency_us"], 300);
        assert_eq!(state["usb"]["latency_peak_us"], 400);
        assert_eq!(state["lan"]["bytes"], 0);
        assert_eq!(state["ssd"]["bytes"], 0);
    }

    #[test]
    fn no_reads_means_no_latency_sample() {
        let live = LiveStats::default();
        let state = telemetry_state(Some(&live));

        assert!(state["usb"]["average_latency_us"].is_null());
    }

    #[test]
    fn complete_state_contains_both_measurement_sources() {
        let d = dispatcher();

        d.stats().record_sent(4096);

        let mut live = LiveStats::default();
        live.batches = 1;
        live.usb.bytes = 8192;

        let state = snapshot(&d, d.config(), Some(&live)).unwrap();

        assert_eq!(state["stats"]["network_bytes"], 4096);
        assert_eq!(state["telemetry"]["usb"]["bytes"], 8192);
        assert_eq!(state["telemetry"]["batches"], 1);
    }
}
