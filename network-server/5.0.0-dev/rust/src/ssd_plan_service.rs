// SPDX-License-Identifier: GPL-3.0-or-later
//! SSD planning and logical capacity recommendations. No builder commands.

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
pub const BUILD_LEASE: Duration = Duration::from_secs(10);
const REFRESH: Duration = Duration::from_secs(5);
const CAPACITY_COOLDOWN: Duration = Duration::from_secs(10);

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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BuildTicket {
    pub id: u64,
    pub total_rows: u32,
    pub base_used_blocks: u32,
    pub target_mib: u32,
}

struct BuildLease {
    ticket: BuildTicket,
    rows: Vec<RankedBlock>,
    expires: Instant,
    last_sequence: u64,
    done: u32,
}

impl BuildLease {
    fn usable(&self, state: ConsoleState, now: Instant) -> bool {
        if now >= self.expires
            || state.target_mib != Some(self.ticket.target_mib)
            || !matches!(state.usb_state, 2 | 3 | 4)
            || !matches!(state.learning_mode, 1 | 2)
        {
            return false;
        }

        let Some(used) = state.used_blocks else {
            return false;
        };

        let Some(added) = used.checked_sub(self.ticket.base_used_blocks)
        else {
            return false;
        };

        if added > self.ticket.total_rows {
            return false;
        }

        let remaining = self.ticket.total_rows - added;

        // Remaining writes must fit both the current allocation
        // and measured free disk space.
        state.copy_room_blocks().is_some_and(|room| room >= remaining)
    }
}

fn encode_page(rows: &[RankedBlock], start: u32) -> Option<Vec<u8>> {
    let start = start as usize;

    if start > rows.len() {
        return None;
    }

    let mut out = Vec::new();

    for row in rows.iter().skip(start).take(PAGE_ROWS) {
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

struct Console {
    sequence: u64,
    touched: Instant,
    state: ConsoleState,
    decision: Option<(Instant, CapacityDecision)>,
    last_capacity_attempt: Option<Instant>,
    plan: Option<FrozenPlan>,
    build: Option<BuildLease>,
    reported_done: Option<u32>,
    reported_total: Option<u32>,
}

#[derive(Default)]
pub struct SsdPlanService {
    planner: SsdPlanner,
    consoles: BTreeMap<SessionKey, Console>,
    latest: Option<SessionKey>,
    last_build_id: u64,
}

impl SsdPlanService {
    pub fn install_history(
        &mut self,
        key: &SessionKey,
        history: Option<crate::ssd_planner::ProfileHistory>,
    ) {
        if self.planner.install_history(key, history) {
            if let Some(console) = self.consoles.get_mut(key) {
                // Refresh next decision; published/frozen rows stay intact.
                console.decision = None;
            }
        }
    }

    /// Live candidates require measured current pressure.
    /// Historical candidates support preparation independently of pressure.
    /// Neither source changes the identity of the verified profile.
    pub fn desired_evidence(
        &self,
        key: &SessionKey,
        now: Instant,
    ) -> Option<crate::persistent_learning::DesiredEvidence> {
        let history = self.planner.history(key)?;

        let mut candidates = Vec::new();
        let mut seen = std::collections::BTreeSet::new();

        for row in self.planner.ranked(key, now) {
            if candidates.len() >= MAX_MAP_BLOCKS as usize {
                break;
            }

            if seen.insert(row.block.clone()) {
                candidates.push(row.block);
            }
        }

        for block in self.planner.historical_candidates(
            key,
            crate::ssd_planner::MAX_HISTORY_ROWS,
        ) {
            if candidates.len() >= MAX_MAP_BLOCKS as usize {
                break;
            }

            if seen.insert(block.clone()) {
                candidates.push(block);
            }
        }

        Some(crate::persistent_learning::DesiredEvidence {
            title_id: history.title_id.clone(),
            revision: history.revision.clone(),
            candidates,
        })
    }

    /// Read-only preparation list for the future outside-game builder.
    pub fn historical_candidates(
        &self,
        key: &SessionKey,
        limit: usize,
    ) -> Vec<crate::ssd_planner::Block> {
        self.planner.historical_candidates(key, limit)
    }

    pub fn observe(
        &mut self,
        mode: TelemetryMode,
        batch: &Batch,
        now: Instant,
    ) {
        self.planner.observe(mode, batch, now);
    }

    pub fn sync(
        &mut self,
        r: &SyncRequest<'_>,
        now: Instant,
    ) -> Option<u32> {
        let key = SessionKey {
            archive: r.archive,
            root: r.root.to_vec(),
            session: r.session,
        };

        if self.consoles.get(&key)
            .is_some_and(|c| r.sequence <= c.sequence)
        {
            return None;
        }

        if !self.consoles.contains_key(&key)
            && self.consoles.len() >= MAX_TRACKED_SESSIONS
        {
            let victim = self.consoles.iter()
                .filter(|(_, c)| {
                    now.saturating_duration_since(c.touched) >= ACTIVE_TIMEOUT
                        || c.build.as_ref().map_or(true, |b| {
                            !b.usable(c.state, now)
                        })
                })
                .min_by_key(|(_, c)| c.touched)
                .map(|(k, _)| k.clone());

            if let Some(victim) = victim {
                self.consoles.remove(&victim);
            } else {
                // Never evict a live reserved build for another session.
                return None;
            }
        }

        let state = ConsoleState::from_sync(r);

        let c = self.consoles.entry(key.clone())
            .or_insert_with(|| Console {
                sequence: 0,
                touched: now,
                state,
                decision: None,
                last_capacity_attempt: None,
                plan: None,
                build: None,
                reported_done: None,
                reported_total: None,
            });

        if now.saturating_duration_since(c.touched) >= ACTIVE_TIMEOUT
            || c.state.used_blocks != state.used_blocks
            || c.state.target_mib != state.target_mib
            || c.state.usb_state != state.usb_state
        {
            c.plan = None;
        }

        // A live build is independent of preview invalidation.
        // USB parking and normal map growth are expected.
        if now.saturating_duration_since(c.touched) >= ACTIVE_TIMEOUT
            || c.build.as_ref().is_some_and(|b| !b.usable(state, now))
        {
            c.build = None;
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

        c.reported_done =
            (r.build_done != crate::control_wire::UNKNOWN_U32)
                .then_some(r.build_done);

        c.reported_total =
            (r.build_total != crate::control_wire::UNKNOWN_U32)
                .then_some(r.build_total);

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

        let candidate = (|| {
            if r.active_mode != 2
                || r.usb_state != 2
                || !matches!(r.learning_mode, 1 | 2)
                || r.build_done != 0
                || r.build_total != 0
                || c.build.is_some()
            {
                return None;
            }

            if c.last_capacity_attempt.is_some_and(|last| {
                now.saturating_duration_since(last) < CAPACITY_COOLDOWN
            }) {
                return None;
            }

            let (at, decision) = c.decision.as_ref()?;

            if now.saturating_duration_since(*at) >= REFRESH
                || !self.planner.has_recent_evidence(&key, now)
                || decision.pressure != pressure
                || !matches!(
                    decision.reason,
                    "grow_hot_set" | "shrink_quiet" | "disk_pressure"
                )
            {
                return None;
            }

            let requested = decision.recommended_mib?;

            if requested == r.target_mib
                || !crate::control_wire::capacity_target_allowed(
                    r.used_blocks,
                    r.min_mib,
                    r.target_mib,
                    r.max_mib,
                    r.free_bytes,
                    requested,
                )
            {
                return None;
            }

            Some(requested)
        })();

        if candidate.is_some() {
            c.last_capacity_attempt = Some(now);
        }

        self.latest = Some(key);
        candidate
    }

    pub fn summary(&self, mode: TelemetryMode, now: Instant)
        -> serde_json::Value
    {
        let unavailable = |reason: &str| {
            serde_json::json!({
                "available": false,
                "enabled": mode.enabled(),
                "execution_enabled": false,
                "capacity_commands_enabled": false,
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
            "capacity_commands_enabled": true,
            "session": key.session.to_string(),
            "evidence_available": evidence,
            "historical_profile": self.planner.history(key).map(|h| {
                serde_json::json!({
                    "title_id": h.title_id,
                    "revision": h.revision,
                    "total_hot_blocks": h.total_hot,
                    "ranked_history_blocks": h.rows.len(),
                    "working_set_limited": h.total_hot > h.rows.len() as u64
                })
            }),
            "pressure": self.planner.current_pressure(key, now),
            "current_mib": c.state.target_mib,
            "used_blocks": c.state.used_blocks,
            "free_bytes": c.state.free_bytes,
            "decision": decision,
            "frozen_build": c.build.as_ref()
                .filter(|b| b.usable(c.state, now))
                .map(|b| serde_json::json!({
                    "id": b.ticket.id.to_string(),
                    "total_rows": b.ticket.total_rows,
                    "processed_rows": b.done,
                    "target_mib": b.ticket.target_mib,
                    "lease_ms": b.expires
                        .saturating_duration_since(now)
                        .as_millis() as u64
                })),
            "reason": if !evidence {
                "waiting_for_telemetry"
            } else if decision.is_none() {
                "refresh_pending"
            } else {
                "planner_active"
            }
        })
    }

    /// Legacy read-only preview.
    /// Pressure gates new plans, not pages of an already frozen preview.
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
            || c.build.as_ref().is_some_and(|b| b.usable(c.state, now))
        {
            return None;
        }

        let ready = c.state.usb_state == 2
            && matches!(c.state.learning_mode, 1 | 2);

        let room = c.state.copy_room_blocks();

        let reusable = ready && room.is_some_and(|room| {
            c.plan.as_ref().is_some_and(|p| {
                now.saturating_duration_since(p.created) < PLAN_TTL
                    && p.map_blocks == map_blocks
                    && p.target_mib == c.state.target_mib
                    && !p.rows.is_empty()
                    && p.rows.len() <= room as usize
            })
        });

        if !reusable {
            c.plan = None;

            if start != 0 {
                return None;
            }

            if !ready
                || self.planner.current_pressure(key, now) != Some(true)
                || !room.is_some_and(|n| n != 0)
            {
                return Some(Vec::new());
            }

            let rows = self.planner.copy_plan(key, c.state, now);

            if rows.is_empty() {
                return Some(Vec::new());
            }

            c.plan = Some(FrozenPlan {
                created: now,
                map_blocks,
                target_mib: c.state.target_mib,
                rows,
            });
        }

        encode_page(&c.plan.as_ref()?.rows, start)
    }

    /// Internal reservation API. No CONTROL command is issued here.
    pub fn begin_build(
        &mut self,
        key: &SessionKey,
        now: Instant,
    ) -> Option<BuildTicket> {
        let c = self.consoles.get_mut(key)?;

        if now.saturating_duration_since(c.touched) >= ACTIVE_TIMEOUT
            || c.state.usb_state != 2
            || !matches!(c.state.learning_mode, 1 | 2)
            || self.planner.current_pressure(key, now) != Some(true)
            || c.build.as_ref().is_some_and(|b| b.usable(c.state, now))
        {
            return None;
        }

        let used = c.state.used_blocks?;
        let target = c.state.target_mib?;
        let room = c.state.copy_room_blocks()?;

        if room == 0 {
            return None;
        }

        let reusable = c.plan.as_ref().is_some_and(|p| {
            now.saturating_duration_since(p.created) < PLAN_TTL
                && p.map_blocks == used
                && p.target_mib == Some(target)
                && !p.rows.is_empty()
                && p.rows.len() <= room as usize
        });

        let rows = if reusable {
            c.plan.take()?.rows
        } else {
            self.planner.copy_plan(key, c.state, now)
        };

        if rows.is_empty() || rows.len() > room as usize {
            return None;
        }

        let id = self.last_build_id.checked_add(1)?;

        let ticket = BuildTicket {
            id,
            total_rows: u32::try_from(rows.len()).ok()?,
            base_used_blocks: used,
            target_mib: target,
        };

        let expires = now.checked_add(BUILD_LEASE)?;

        c.plan = None;

        c.build = Some(BuildLease {
            ticket,
            rows,
            expires,
            last_sequence: c.sequence,
            done: 0,
        });

        self.last_build_id = id;

        Some(ticket)
    }

    /// Immutable execution pages, independent of later pressure changes.
    pub fn build_page(
        &self,
        key: &SessionKey,
        id: u64,
        start: u32,
        now: Instant,
    ) -> Option<Vec<u8>> {
        let c = self.consoles.get(key)?;
        let b = c.build.as_ref()?;

        if now.saturating_duration_since(c.touched) >= ACTIVE_TIMEOUT
            || b.ticket.id != id
            || !b.usable(c.state, now)
        {
            return None;
        }

        encode_page(&b.rows, start)
    }

    /// Renew only against a fresh validated console sequence.
    pub fn renew_build(
        &mut self,
        key: &SessionKey,
        id: u64,
        sequence: u64,
        now: Instant,
    ) -> bool {
        let Some(c) = self.consoles.get_mut(key) else {
            return false;
        };

        let Some(b) = c.build.as_mut() else {
            return false;
        };

        let (Some(done), Some(total), Some(used)) = (
            c.reported_done, c.reported_total, c.state.used_blocks
        ) else {
            return false;
        };

        let Some(added) = used.checked_sub(b.ticket.base_used_blocks)
        else {
            return false;
        };

        if now.saturating_duration_since(c.touched) >= ACTIVE_TIMEOUT
            || b.ticket.id != id
            || sequence != c.sequence
            || sequence <= b.last_sequence
            || total != b.ticket.total_rows
            || done < b.done
            || done > total
            || added > done
            || !b.usable(c.state, now)
        {
            return false;
        }

        let Some(expires) = now.checked_add(BUILD_LEASE) else {
            return false;
        };

        b.last_sequence = sequence;
        b.done = done;
        b.expires = expires;

        true
    }

    pub fn finish_build(
        &mut self,
        key: &SessionKey,
        id: u64,
        now: Instant,
    ) -> bool {
        let Some(c) = self.consoles.get_mut(key) else {
            return false;
        };

        let complete = c.build.as_ref().is_some_and(|b| {
            b.ticket.id == id
                && b.done == b.ticket.total_rows
                && b.usable(c.state, now)
                && now.saturating_duration_since(c.touched) < ACTIVE_TIMEOUT
        });

        if complete {
            c.build = None;
        }

        complete
    }

    pub fn cancel_build(&mut self, key: &SessionKey, id: u64) -> bool {
        let Some(c) = self.consoles.get_mut(key) else {
            return false;
        };

        if c.build.as_ref().is_some_and(|b| b.ticket.id == id) {
            c.build = None;
            return true;
        }

        false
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
    fn logical_capacity_reacts_to_measured_disk_pressure() {
        let now = Instant::now();
        let mut s = SsdPlanService::default();

        s.observe(TelemetryMode::Learn, &batch(1, 0), now);

        let at = now + Duration::from_secs(1);

        s.observe(TelemetryMode::Learn, &batch(2, 20_000), at);

        let mut r = status();
        r.min_mib = 64;
        r.target_mib = 1024;
        r.max_mib = 2048;
        r.free_bytes = 384 * 1024 * 1024;

        assert_eq!(s.sync(&r, at), Some(128));
        assert_eq!(s.sync(&r, at), None);

        r.sequence = 2;

        let next = at + Duration::from_secs(1);

        assert_eq!(s.sync(&r, next), None);
    }

    #[test]
    fn logical_capacity_refuses_unknown_space_and_active_builder() {
        let now = Instant::now();
        let mut s = SsdPlanService::default();

        s.observe(TelemetryMode::Learn, &batch(1, 0), now);

        let at = now + Duration::from_secs(1);

        s.observe(TelemetryMode::Learn, &batch(2, 20_000), at);

        let mut r = status();
        r.min_mib = 64;
        r.target_mib = 1024;
        r.max_mib = 2048;
        r.free_bytes = UNKNOWN_U64;

        assert_eq!(s.sync(&r, at), None);

        r.sequence = 2;
        r.free_bytes = 384 * 1024 * 1024;
        r.usb_state = 4;
        r.build_total = 10;

        assert_eq!(s.sync(
            &r, at + Duration::from_secs(1)
        ), None);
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
    fn frozen_preview_survives_pressure_loss() {
        let now = Instant::now();
        let mut s = SsdPlanService::default();

        s.observe(TelemetryMode::Learn, &batch(1, 0), now);

        let t = now + Duration::from_secs(1);

        s.observe(TelemetryMode::Learn, &batch(2, 20_000), t);
        s.sync(&status(), t);

        let first = s.page(&key(), 0, 0, t).unwrap();
        let second = s.page(&key(), 64, 0, t).unwrap();

        let mut r = status();

        for i in 2..=7 {
            let at = now + Duration::from_secs(i);

            s.observe(TelemetryMode::Learn, &batch(i + 1, 20_000), at);
            r.sequence = i;
            s.sync(&r, at);
        }

        let at = now + Duration::from_secs(7);

        assert_eq!(s.planner.current_pressure(&key(), at), Some(false));

        assert_eq!(s.page(&key(), 0, 0, at).unwrap(), first);
        assert_eq!(s.page(&key(), 64, 0, at).unwrap(), second);

        // A new execution reservation still requires fresh pressure.
        assert!(s.begin_build(&key(), at).is_none());
    }

    #[test]
    fn build_lease_survives_usb_parking_and_map_growth() {
        let now = Instant::now();
        let mut s = SsdPlanService::default();

        s.observe(TelemetryMode::Learn, &batch(1, 0), now);

        let t = now + Duration::from_secs(1);

        s.observe(TelemetryMode::Learn, &batch(2, 20_000), t);
        s.sync(&status(), t);

        let preview = s.page(&key(), 0, 0, t).unwrap();
        let ticket = s.begin_build(&key(), t).unwrap();

        assert_eq!(ticket.total_rows, 70);
        assert_ne!(ticket.id, 0);
        assert!(s.begin_build(&key(), t).is_none());

        assert_eq!(
            s.build_page(&key(), ticket.id, 0, t).unwrap(),
            preview
        );

        let second = s.build_page(&key(), ticket.id, 64, t).unwrap();

        let mut r = status();

        r.usb_state = 4;
        r.used_blocks = 2;
        r.build_done = 2;
        r.build_total = ticket.total_rows;
        r.free_bytes -= 2 * BLOCK_BYTES;

        for i in 2..=7 {
            let at = now + Duration::from_secs(i);

            s.observe(TelemetryMode::Learn, &batch(i + 1, 20_000), at);

            r.sequence = i;
            s.sync(&r, at);

            assert!(s.renew_build(&key(), ticket.id, i, at));
        }

        let at = now + Duration::from_secs(7);

        assert_eq!(s.planner.current_pressure(&key(), at), Some(false));

        assert_eq!(
            s.build_page(&key(), ticket.id, 64, at).unwrap(),
            second
        );

        assert!(!s.renew_build(&key(), ticket.id, 7, at));
        assert!(s.build_page(&key(), ticket.id + 1, 0, at).is_none());
        assert!(!s.finish_build(&key(), ticket.id, at));

        r.sequence = 8;
        r.usb_state = 2;
        r.used_blocks = 70;
        r.build_done = 70;
        r.free_bytes = status().free_bytes - 70 * BLOCK_BYTES;

        let at = now + Duration::from_secs(8);

        s.sync(&r, at);

        assert!(s.renew_build(&key(), ticket.id, 8, at));
        assert!(s.finish_build(&key(), ticket.id, at));
        assert!(s.build_page(&key(), ticket.id, 0, at).is_none());
    }

    #[test]
    fn build_lease_expires_without_renewal() {
        let now = Instant::now();
        let mut s = SsdPlanService::default();

        s.observe(TelemetryMode::Learn, &batch(1, 0), now);

        let t = now + Duration::from_secs(1);

        s.observe(TelemetryMode::Learn, &batch(2, 20_000), t);
        s.sync(&status(), t);

        let ticket = s.begin_build(&key(), t).unwrap();
        let mut r = status();

        for (sequence, seconds) in [(2, 4), (3, 8), (4, 12)] {
            r.sequence = sequence;
            s.sync(&r, now + Duration::from_secs(seconds));
        }

        let at = now + Duration::from_secs(12);

        assert!(s.build_page(&key(), ticket.id, 0, at).is_none());
        assert!(!s.renew_build(&key(), ticket.id, 4, at));
    }

    #[test]
    fn build_lease_cancels_when_disk_space_becomes_unknown() {
        let now = Instant::now();
        let mut s = SsdPlanService::default();

        s.observe(TelemetryMode::Learn, &batch(1, 0), now);

        let t = now + Duration::from_secs(1);

        s.observe(TelemetryMode::Learn, &batch(2, 20_000), t);
        s.sync(&status(), t);

        let ticket = s.begin_build(&key(), t).unwrap();

        let mut r = status();

        r.sequence = 2;
        r.free_bytes = UNKNOWN_U64;

        let at = now + Duration::from_secs(2);

        s.sync(&r, at);

        assert!(s.build_page(&key(), ticket.id, 0, at).is_none());
        assert!(!s.renew_build(&key(), ticket.id, 2, at));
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
