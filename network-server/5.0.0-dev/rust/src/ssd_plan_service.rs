// SPDX-License-Identifier: GPL-3.0-or-later
//! Read-only SSD plan service on CONTROL. No builder commands.

use crate::config::TelemetryMode;
use crate::control_sync::ACTIVE_TIMEOUT;
use crate::control_wire::SyncRequest;
use crate::learning_session::SessionKey;
use crate::ssd_planner::{
    CapacityDecision, ConsoleState, RankedBlock, SsdPlanner,
    MAX_MAP_BLOCKS, MAX_TRACKED_SESSIONS,
};
use crate::telemetry_decode::Batch;

use std::collections::BTreeMap;
use std::time::{Duration, Instant};

pub const PAGE_ROWS: usize = 64;
pub const PLAN_TTL: Duration = Duration::from_secs(30);
const REFRESH: Duration = Duration::from_secs(5);

#[derive(Debug, PartialEq, Eq)]
pub struct PlanRequest<'a> {
    pub archive: [u8; 16],
    pub root: &'a [u8],
    pub start: u32,
    pub map_blocks: u32,
}

/// Existing SSD1 format. Only read-only PLAN requests are enabled.
pub fn decode_request(body: &[u8]) -> Option<PlanRequest<'_>> {
    if body.len() < 31
        || body.len() > 4096
        || &body[..4] != b"SSD1"
        || body[20] != 0
    {
        return None;
    }

    let archive = body[4..20].try_into().ok()?;
    let start = u32::from_be_bytes(body[21..25].try_into().ok()?);
    let map_blocks = u32::from_be_bytes(body[25..29].try_into().ok()?);
    let root_len = u16::from_be_bytes(body[29..31].try_into().ok()?) as usize;

    if body.len() != 31 + root_len
        || start > MAX_MAP_BLOCKS
        || map_blocks > MAX_MAP_BLOCKS
    {
        return None;
    }

    Some(PlanRequest {
        archive,
        root: &body[31..],
        start,
        map_blocks,
    })
}

struct FrozenPlan {
    created: Instant,
    map_blocks: u32,
    target_mib: Option<u32>,
    rows: Vec<RankedBlock>,
}

struct Console {
    sequence: u64,
    touched: Instant,
    state: ConsoleState,
    decision: Option<(Instant, CapacityDecision)>,
    plan: Option<FrozenPlan>,
}

#[derive(Default)]
pub struct SsdPlanService {
    planner: SsdPlanner,
    consoles: BTreeMap<SessionKey, Console>,
    latest: Option<SessionKey>,
}

impl SsdPlanService {
    pub fn observe(
        &mut self,
        mode: TelemetryMode,
        batch: &Batch,
        now: Instant,
    ) {
        self.planner.observe(mode, batch, now);
    }

    pub fn sync(&mut self, r: &SyncRequest<'_>, now: Instant) {
        let key = SessionKey {
            archive: r.archive,
            root: r.root.to_vec(),
            session: r.session,
        };

        if self.consoles.get(&key)
            .is_some_and(|c| r.sequence <= c.sequence)
        {
            return;
        }

        if !self.consoles.contains_key(&key)
            && self.consoles.len() >= MAX_TRACKED_SESSIONS
        {
            let victim = self.consoles.iter()
                .min_by_key(|(_, c)| c.touched)
                .map(|(k, _)| k.clone());

            if let Some(victim) = victim {
                self.consoles.remove(&victim);
            }
        }

        let state = ConsoleState::from_sync(r);

        let c = self.consoles.entry(key.clone())
            .or_insert_with(|| Console {
                sequence: 0,
                touched: now,
                state,
                decision: None,
                plan: None,
            });

        if now.saturating_duration_since(c.touched) >= ACTIVE_TIMEOUT
            || c.state.used_blocks != state.used_blocks
            || c.state.target_mib != state.target_mib
            || c.state.usb_state != state.usb_state
        {
            c.plan = None;
        }

        let changed = c.state.used_blocks != state.used_blocks
            || c.state.target_mib != state.target_mib
            || c.state.min_mib != state.min_mib
            || c.state.max_mib != state.max_mib
            || c.state.usb_state != state.usb_state
            || c.state.learning_mode != state.learning_mode
            || c.state.free_bytes.is_some() != state.free_bytes.is_some();

        c.sequence = r.sequence;
        c.touched = now;
        c.state = state;

        let pressure = self.planner.current_pressure(&key, now);

        let refresh = changed || c.decision.as_ref().map_or(true, |(at, d)| {
            now.saturating_duration_since(*at) >= REFRESH
                || d.pressure != pressure
        });

        if refresh {
            c.decision = self.planner
                .has_recent_evidence(&key, now)
                .then(|| (now, self.planner.capacity(&key, state, now)));
        }

        self.latest = Some(key);
    }

    pub fn summary(&self, mode: TelemetryMode, now: Instant)
        -> serde_json::Value
    {
        let unavailable = |reason: &str| {
            serde_json::json!({
                "available": false,
                "enabled": mode.enabled(),
                "execution_enabled": false,
                "reason": reason
            })
        };

        if !mode.enabled() {
            return unavailable("learning_off");
        }

        let Some(key) = self.latest.as_ref() else {
            return unavailable("waiting_for_control");
        };

        let Some(c) = self.consoles.get(key) else {
            return unavailable("waiting_for_control");
        };

        if now.saturating_duration_since(c.touched) >= ACTIVE_TIMEOUT {
            return unavailable("control_stale");
        }

        let evidence = self.planner.has_recent_evidence(key, now);

        let decision = c.decision.as_ref()
            .filter(|(at, d)| {
                evidence
                    && now.saturating_duration_since(*at) < REFRESH
                    && d.pressure == self.planner.current_pressure(key, now)
            })
            .map(|(_, d)| d);

        serde_json::json!({
            "available": true,
            "enabled": true,
            "execution_enabled": false,
            "session": key.session.to_string(),
            "evidence_available": evidence,
            "pressure": self.planner.current_pressure(key, now),
            "current_mib": c.state.target_mib,
            "used_blocks": c.state.used_blocks,
            "free_bytes": c.state.free_bytes,
            "decision": decision,
            "reason": if !evidence {
                "waiting_for_telemetry"
            } else if decision.is_none() {
                "refresh_pending"
            } else {
                "planner_active"
            }
        })
    }

    pub fn page(
        &mut self,
        key: &SessionKey,
        start: u32,
        map_blocks: u32,
        now: Instant,
    ) -> Option<Vec<u8>> {
        let c = self.consoles.get_mut(key)?;

        if now.saturating_duration_since(c.touched) >= ACTIVE_TIMEOUT
            || c.state.used_blocks != Some(map_blocks)
        {
            return None;
        }

        let room = c.state.copy_room_blocks();

        let eligible =
            self.planner.current_pressure(key, now) == Some(true)
                && c.state.usb_state == 2
                && matches!(c.state.learning_mode, 1 | 2)
                && room.is_some_and(|n| n != 0);

        if !eligible {
            c.plan = None;
            return (start == 0).then(Vec::new);
        }

        let room = room?;

        let reusable = c.plan.as_ref().is_some_and(|p| {
            now.saturating_duration_since(p.created) < PLAN_TTL
                && p.map_blocks == map_blocks
                && p.target_mib == c.state.target_mib
                && p.rows.len() <= room as usize
        });

        if start == 0 && !reusable {
            c.plan = Some(FrozenPlan {
                created: now,
                map_blocks,
                target_mib: c.state.target_mib,
                rows: self.planner.copy_plan(key, c.state, now),
            });
        } else if !reusable {
            return None;
        }

        let plan = c.plan.as_ref()?;
        let start = start as usize;

        if start > plan.rows.len() {
            return None;
        }

        let mut out = Vec::new();

        for row in plan.rows.iter().skip(start).take(PAGE_ROWS) {
            let name = &row.block.volume;

            if name.is_empty() || name.len() > 32 {
                return None;
            }

            out.push(name.len() as u8);
            out.extend_from_slice(name);
            out.extend_from_slice(&row.block.block.to_be_bytes());
        }

        Some(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::control_wire::UNKNOWN_U64;
    use crate::learning_blocks::BLOCK_BYTES;
    use crate::telemetry_decode::{DataWaitSample, Event, Source};

    fn key() -> SessionKey {
        SessionKey {
            archive: [7; 16],
            root: b"fixture".to_vec(),
            session: 11,
        }
    }

    fn status() -> SyncRequest<'static> {
        SyncRequest {
            archive: [7; 16],
            session: 11,
            sequence: 1,
            ack_id: 0,
            ack_state: 0,
            active_mode: 2,
            usb_state: 2,
            learning_mode: 1,
            used_blocks: 0,
            min_mib: 0,
            target_mib: 32,
            max_mib: 64,
            free_bytes: 2 * 1024 * 1024 * 1024,
            build_done: 0,
            build_total: 0,
            root: b"fixture",
        }
    }

    fn batch(tick: u64, wait: u64) -> Batch {
        Batch {
            archive: [7; 16],
            root: b"fixture".to_vec(),
            session: 11,
            dropped: 0,
            volumes: BTreeMap::from([(1, b"data.pak".to_vec())]),
            events: vec![Event {
                end_us: tick * 1_000_000 - 100,
                offset: 0,
                length: (70 * BLOCK_BYTES) as u32,
                latency_us: 500,
                volume: 1,
                source: Source::Usb,
                ok: true,
                timing: None,
            }],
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
    fn stable_pages_and_session_expiry() {
        let now = Instant::now();

        let mut s = SsdPlanService::default();

        s.observe(TelemetryMode::Learn, &batch(1, 0), now);

        let t = now + Duration::from_secs(1);

        s.observe(TelemetryMode::Learn, &batch(2, 20_000), t);
        s.sync(&status(), t);

        let first = s.page(&key(), 0, 0, t).unwrap();
        let second = s.page(&key(), 64, 0, t).unwrap();

        assert_eq!(first.len(), 64 * 13);
        assert_eq!(second.len(), 6 * 13);

        assert_eq!(
            u32::from_be_bytes(second[9..13].try_into().unwrap()),
            64
        );

        assert_eq!(s.page(&key(), 0, 0, t).unwrap(), first);
        assert!(s.page(&key(), 70, 0, t).unwrap().is_empty());
        assert!(s.page(&key(), 71, 0, t).is_none());
        assert!(s.page(&key(), 0, 1, t).is_none());

        assert!(s.page(
            &key(), 0, 0, t + Duration::from_secs(6)
        ).is_none());
    }

    #[test]
    fn live_summary_preserves_unknown_disk_space() {
        let now = Instant::now();

        let mut s = SsdPlanService::default();

        s.observe(TelemetryMode::Learn, &batch(1, 0), now);

        let t = now + Duration::from_secs(1);

        s.observe(TelemetryMode::Learn, &batch(2, 20_000), t);

        let mut r = status();
        r.free_bytes = UNKNOWN_U64;

        s.sync(&r, t);

        assert!(s.page(&key(), 0, 0, t).unwrap().is_empty());

        let summary = s.summary(TelemetryMode::Learn, t);

        assert_eq!(summary["execution_enabled"], false);
        assert!(summary["free_bytes"].is_null());
        assert!(summary["decision"]["recommended_mib"].is_null());
    }

    #[test]
    fn wire_rejects_build_and_malformed_requests() {
        let mut b = b"SSD1".to_vec();
        b.extend_from_slice(&[7; 16]);
        b.push(0);
        b.extend_from_slice(&0u32.to_be_bytes());
        b.extend_from_slice(&0u32.to_be_bytes());
        b.extend_from_slice(&7u16.to_be_bytes());
        b.extend_from_slice(b"fixture");

        assert_eq!(decode_request(&b).unwrap().root, b"fixture");

        b[20] = 1;
        assert!(decode_request(&b).is_none());

        b[20] = 0;
        b.pop();

        assert!(decode_request(&b).is_none());
    }
}
