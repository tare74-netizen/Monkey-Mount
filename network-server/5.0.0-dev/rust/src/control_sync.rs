// SPDX-License-Identifier: GPL-3.0-or-later
//! Bounded CONTROL state. No access to DATA workers.

use crate::control_wire::*;
use crate::learning_session::SessionKey;
use std::collections::BTreeMap;
use std::net::IpAddr;
use std::time::{Duration, Instant};

/// Production registry accepts either explicitly validated wire version.
pub fn decode_report(payload: &[u8]) -> Option<SyncRequest<'_>> {
    decode_request(payload).or_else(|| decode_policy_request(payload).map(|(r, _)| r))
}

pub const MAX_SESSIONS: usize = 64;
pub const ACTIVE_TIMEOUT: Duration = Duration::from_secs(5);
pub const RETENTION: Duration = Duration::from_secs(120);

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct SyncKey {
    pub peer: IpAddr,
    pub session: SessionKey,
}

impl SyncKey {
    pub fn from_request(peer: IpAddr, r: &SyncRequest<'_>) -> Self {
        Self {
            peer,
            session: SessionKey {
                archive: r.archive,
                root: r.root.to_vec(),
                session: r.session,
            },
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SyncError {
    Invalid,
    Capacity,
}

#[derive(Clone, Copy)]
struct Pending {
    id: u64,
    command: u8,
    argument: u64,
    expires: Instant,
}

struct Session {
    payload: Vec<u8>,
    touched: Instant,
    highest_id: u64,
    pending: Option<Pending>,
}

#[derive(Default)]
pub struct SyncRegistry {
    sessions: BTreeMap<SyncKey, Session>,
}

fn terminal(ack: u8) -> bool {
    matches!(ack, ACK_DONE | ACK_REJECTED | ACK_FAILED | ACK_CANCELLED)
}

impl SyncRegistry {
    pub fn len(&self) -> usize {
        self.sessions.len()
    }

    pub fn is_empty(&self) -> bool {
        self.sessions.is_empty()
    }

    /// Bind base metrics to a unique, live CONTROL session owned by
    /// the reporting peer. No optimisation permission is derived here.
    pub fn accepts_io(&self, peer: IpAddr, report: &IoSnapshot, now: Instant) -> bool {
        let mut matches = self.sessions.iter().filter(|(key, state)| {
            key.peer == peer
                && key.session.archive == report.archive
                && key.session.session == report.session
                && now.saturating_duration_since(state.touched) < ACTIVE_TIMEOUT
                && decode_report(&state.payload)
                    .is_some_and(|r| r.active_mode != MODE_PREPARATION)
        });
        matches.next().is_some() && matches.next().is_none()
    }

    pub fn exchange(
        &mut self,
        peer: IpAddr,
        payload: &[u8],
        now: Instant,
    ) -> Result<SyncReply, SyncError> {
        let r = decode_report(payload).ok_or(SyncError::Invalid)?;
        let key = SyncKey::from_request(peer, &r);

        self.sessions
            .retain(|_, s| now.saturating_duration_since(s.touched) < RETENTION);

        // A Manager preparation session may not overlap another
        // current session reported by the same console endpoint.
        if r.active_mode == MODE_PREPARATION
            && self.sessions.iter().any(|(other, state)| {
                other != &key
                    && other.peer == peer
                    && now.saturating_duration_since(state.touched)
                        < ACTIVE_TIMEOUT
            })
        {
            return Err(SyncError::Invalid);
        }

        if !self.sessions.contains_key(&key) {
            if self.sessions.len() >= MAX_SESSIONS {
                return Err(SyncError::Capacity);
            }

            self.sessions.insert(
                key.clone(),
                Session {
                    payload: payload.to_vec(),
                    touched: now,
                    highest_id: r.ack_id,
                    pending: None,
                },
            );
        }

        let s = self.sessions.get_mut(&key).ok_or(SyncError::Invalid)?;

        if now.saturating_duration_since(s.touched) >= ACTIVE_TIMEOUT {
            s.pending = None;
        }

        let old = decode_report(&s.payload).ok_or(SyncError::Invalid)?;

        // A preparation session cannot turn into a game session,
        // or vice versa, merely by changing its reported mode.
        if (r.active_mode == MODE_PREPARATION)
            != (old.active_mode == MODE_PREPARATION)
        {
            return Err(SyncError::Invalid);
        }

        if r.sequence < old.sequence {
            return Err(SyncError::Invalid);
        }

        if r.sequence == old.sequence {
            // Identical retries do not refresh activity or leases.
            if payload != s.payload.as_slice() {
                return Err(SyncError::Invalid);
            }
        } else {
            if r.ack_id < old.ack_id || r.ack_id > s.highest_id {
                return Err(SyncError::Invalid);
            }

            if r.ack_id == old.ack_id {
                if terminal(old.ack_state) && r.ack_state != old.ack_state {
                    return Err(SyncError::Invalid);
                }

                if old.ack_state == ACK_RUNNING && r.ack_state == ACK_ACCEPTED {
                    return Err(SyncError::Invalid);
                }
            }

            if s.pending
                .is_some_and(|p| p.id == r.ack_id && terminal(r.ack_state))
            {
                s.pending = None;
            }

            s.payload = payload.to_vec();
            s.touched = now;
        }

        if now.saturating_duration_since(s.touched) >= ACTIVE_TIMEOUT {
            s.pending = None;
        }

        if let Some(p) = s.pending {
            let remaining = p.expires.saturating_duration_since(now).as_millis();

            if remaining > 0 {
                return Ok(SyncReply {
                    session: r.session,
                    sequence: r.sequence,
                    command_id: p.id,
                    lease_ms: remaining.min(u128::from(MAX_LEASE_MS)) as u32,
                    command: p.command,
                    argument: p.argument,
                });
            }

            s.pending = None;
        }

        Ok(SyncReply::idle(r.session, r.sequence))
    }

    pub fn plan_session(
        &self,
        peer: IpAddr,
        archive: &[u8; 16],
        root: &[u8],
        now: Instant,
    ) -> Option<SessionKey> {
        let active = |s: &Session| {
            now.saturating_duration_since(s.touched) < ACTIVE_TIMEOUT
        };

        let mut matching = self.sessions.iter()
            .filter(|(k, s)| {
                k.peer == peer
                    && &k.session.archive == archive
                    && k.session.root.as_slice() == root
                    && active(s)
            });

        let (key, selected) = matching.next()?;

        let report = decode_report(&selected.payload)?;

        if report.active_mode == MODE_PREPARATION
            && self.sessions.iter().any(|(other, state)| {
                other != key
                    && other.peer == peer
                    && active(state)
            })
        {
            return None;
        }

        if matching.next().is_some() {
            return None;
        }

        if self.sessions.iter().any(|(other, s)| {
            other.peer != peer
                && other.session == key.session
                && active(s)
        }) {
            return None;
        }

        Some(key.session.clone())
    }

    /// Authorize an inventory page against the latest unambiguous
    /// active CONTROL report. The root comes from that report, not OP12.
    pub fn inventory_session(
        &self,
        peer: IpAddr,
        page: &InventoryPage<'_>,
        now: Instant,
    ) -> Option<SyncKey> {
        let mut matching = self.sessions.iter()
            .filter(|(key, state)| {
                key.peer == peer
                    && key.session.archive == page.archive
                    && key.session.session == page.session
                    && now.saturating_duration_since(state.touched)
                        < ACTIVE_TIMEOUT
            });

        let (key, state) = matching.next()?;

        if matching.next().is_some() {
            return None;
        }

        let report = decode_report(&state.payload)?;

        if report.sequence != page.sequence
            || report.used_blocks != page.total
            || self.plan_session(
                peer, &page.archive, report.root, now
            )? != key.session
        {
            return None;
        }

        Some(key.clone())
    }

    /// Authorize only a current, unambiguous CONTROL session.
    /// No new reservation may race an outstanding CONTROL command.
    pub fn build_session(
        &self,
        peer: IpAddr,
        request: &BuildRequest,
        now: Instant,
    ) -> Option<SyncKey> {
        if !request.valid() {
            return None;
        }

        let mut matching = self.sessions.iter()
            .filter(|(key, state)| {
                key.peer == peer
                    && key.session.archive == request.archive
                    && key.session.session == request.session
                    && now.saturating_duration_since(state.touched)
                        < ACTIVE_TIMEOUT
            });

        let (key, state) = matching.next()?;

        if matching.next().is_some() {
            return None;
        }

        let report = decode_report(&state.payload)?;

        if report.sequence != request.sequence
            || self.plan_session(
                peer, &request.archive, report.root, now
            )? != key.session
        {
            return None;
        }

        if matches!(request.action, BUILD_INSPECT | BUILD_SHRINK)
            && report.active_mode != MODE_PREPARATION
        {
            return None;
        }

        if request.action != BUILD_CANCEL
            && !matches!(report.active_mode, 2 | MODE_PREPARATION)
        {
            return None;
        }

        if matches!(request.action,
            BUILD_BEGIN | BUILD_INSPECT | BUILD_SHRINK)
            && (
                !matches!(report.usb_state, 2 | USB_PREPARATION | crate::control_wire::USB_FILLER_READY)
                || report.build_done != 0
                || report.build_total != 0
                || state.pending.is_some_and(|p| p.expires > now)
            )
        {
            return None;
        }

        Some(key.clone())
    }

    /// Management snapshot only. Stale and unknown data stay explicit.
    pub fn snapshot(&self, now: Instant) -> serde_json::Value {
        let retained = self.sessions.values()
            .filter(|s| {
                now.saturating_duration_since(s.touched) < RETENTION
            });

        let active_sessions = retained.clone()
            .filter(|s| {
                now.saturating_duration_since(s.touched) < ACTIVE_TIMEOUT
            })
            .count();

        let latest = retained.max_by_key(|s| s.touched)
            .and_then(|s| {
                let r = decode_report(&s.payload)?;
                let age = now.saturating_duration_since(s.touched);

                let known = |n: u32| {
                    (n != UNKNOWN_U32).then_some(n)
                };

                Some(serde_json::json!({
                    "active": age < ACTIVE_TIMEOUT,
                    "age_ms": age.as_millis() as u64,
                    "session": r.session.to_string(),
                    "archive": r.archive.iter().map(|b| format!("{b:02x}")).collect::<Vec<_>>().join(""),
                    "root": std::str::from_utf8(r.root).ok(),
                    "active_mode": (r.active_mode != 0)
                        .then_some(r.active_mode),
                    "usb_state": (r.usb_state != 0)
                        .then_some(r.usb_state),
                    "learning_mode": (r.learning_mode != 255)
                        .then_some(r.learning_mode),
                    "used_blocks": known(r.used_blocks),
                    "min_mib": known(r.min_mib),
                    "target_mib": known(r.target_mib),
                    "max_mib": known(r.max_mib),
                    "free_bytes": (r.free_bytes != UNKNOWN_U64)
                        .then_some(r.free_bytes),
                    "build_done": known(r.build_done),
                    "build_total": known(r.build_total),
                    "ack_id": (r.ack_id != 0)
                        .then(|| r.ack_id.to_string()),
                    "ack_state": r.ack_state,
                    "wire_version": if decode_policy_request(&s.payload).is_some() { "MCS2" } else { "MCS1" },
                    // Observed policy, never an acknowledgement of a stored revision.
                    "policy": decode_policy_request(&s.payload).map(|(_, p)| serde_json::json!({
                        "ssd_enabled": p.ssd_enabled,
                        "update_during_game": p.update_during_game,
                        "automatic_mode": p.automatic_mode,
                        "cache_writable": p.cache_writable,
                        "lan_source": p.lan_source,
                        "usb_source": p.usb_source,
                        "lan_lanes": p.lan_lanes,
                        "usb_adaptive": p.usb_adaptive,
                        "min_mib": known(p.min_mib),
                        "initial_mib": known(p.initial_mib),
                        "max_mib": known(p.max_mib)
                    }))
                }))
            });

        serde_json::json!({
            "available": true,
            "active_sessions": active_sessions,
            "latest": latest
        })
    }

    /// Issue a logical target against exactly the report the planner used.
    /// No command is issued against a replaced or ambiguous session.
    pub fn issue_capacity_for_report(
        &mut self,
        peer: IpAddr,
        payload: &[u8],
        requested: u32,
        now: Instant,
    ) -> Option<SyncReply> {
        let r = decode_report(payload)?;
        let key = SyncKey::from_request(peer, &r);

        if self.plan_session(peer, &r.archive, r.root, now)?
            != key.session
        {
            return None;
        }

        let s = self.sessions.get(&key)?;

        if s.payload.as_slice() != payload
            || now.saturating_duration_since(s.touched) >= ACTIVE_TIMEOUT
            || s.pending.is_some_and(|p| p.expires > now)
            || r.active_mode != 2
            || !matches!(r.usb_state, 2 | crate::control_wire::USB_FILLER_READY)
            || !matches!(r.learning_mode, 1 | 2)
            || r.build_done != 0
            || r.build_total != 0
            || requested == r.target_mib
            || !capacity_target_allowed(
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

        self.issue(
            &key,
            CMD_SSD_CAPACITY,
            u64::from(requested),
            3000,
            now,
        )?;

        self.exchange(peer, payload, now).ok()
    }

    /// Issue against exactly the current verified CONTROL report.
    /// Native Single and Manager preparation are not eligible.
    pub fn issue_mode_for_report(
        &mut self,
        peer: IpAddr,
        payload: &[u8],
        command: u8,
        now: Instant,
    ) -> Option<SyncReply> {
        let r = decode_report(payload)?;
        let key = SyncKey::from_request(peer, &r);

        if self.plan_session(peer, &r.archive, r.root, now)?
            != key.session
        {
            return None;
        }

        let s = self.sessions.get(&key)?;

        let eligible = match command {
            CMD_SINGLE => (r.active_mode, r.usb_state) == (2, 2),
            CMD_DUAL => (r.active_mode, r.usb_state) == (1, 3),
            _ => false,
        };

        if !eligible
            || s.payload.as_slice() != payload
            || now.saturating_duration_since(s.touched)
                >= ACTIVE_TIMEOUT
            || s.pending.is_some_and(|p| p.expires > now)
            || !matches!(r.learning_mode, 1 | 2)
            || r.build_done != 0
            || r.build_total != 0
        {
            return None;
        }

        self.issue(&key, command, 0, 3000, now)?;

        self.exchange(peer, payload, now).ok()
    }

    /// Internal server API only. No client can issue a command.
    pub fn issue(
        &mut self,
        key: &SyncKey,
        command: u8,
        argument: u64,
        lease_ms: u32,
        now: Instant,
    ) -> Option<u64> {
        if command == CMD_NONE {
            return None;
        }

        let s = self.sessions.get_mut(key)?;

        if now.saturating_duration_since(s.touched) >= ACTIVE_TIMEOUT {
            return None;
        }

        let r = decode_report(&s.payload)?;

        // Manager preparation is pull-based OP13 only.
        // Never send game mode or capacity commands to it.
        if r.active_mode == MODE_PREPARATION {
            return None;
        }

        if command == CMD_SSD_CAPACITY {
            if r.max_mib == UNKNOWN_U32
                || r.min_mib == UNKNOWN_U32
                || argument < u64::from(r.min_mib)
                || argument > u64::from(r.max_mib)
            {
                return None;
            }
        }

        // Cancellation/USB return may supersede an active operation.
        if s.pending.is_some_and(|p| p.expires > now)
            && !matches!(command, CMD_CANCEL_BUILD | CMD_RETURN_USB)
        {
            return None;
        }

        let id = s.highest_id.checked_add(1)?;

        let validated = SyncReply {
            session: r.session,
            sequence: r.sequence,
            command_id: id,
            lease_ms,
            command,
            argument,
        };

        // Reject unsupported commands and invalid leases.
        validated.encode()?;

        let expires = now.checked_add(Duration::from_millis(u64::from(lease_ms)))?;

        s.highest_id = id;
        s.pending = Some(Pending {
            id,
            command,
            argument,
            expires,
        });

        Some(id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn peer() -> IpAddr {
        "127.0.0.1".parse().unwrap()
    }

    fn status() -> SyncRequest<'static> {
        SyncRequest {
            archive: [7; 16],
            session: 11,
            sequence: 1,
            ack_id: 0,
            ack_state: ACK_NONE,
            active_mode: 2,
            usb_state: 2,
            learning_mode: 1,
            used_blocks: 512,
            min_mib: 256,
            target_mib: 256,
            max_mib: 32768,
            free_bytes: UNKNOWN_U64,
            build_done: 0,
            build_total: 0,
            root: b"fixture",
        }
    }

    fn body(r: &SyncRequest<'_>) -> Vec<u8> {
        let mut b = [0; MAX_BODY];
        let n = r.encode(&mut b).unwrap();
        b[..n].to_vec()
    }

    #[test]
    fn mcs2_observed_policy_and_legacy_session_fallback() {
        let now = Instant::now();
        let mut engine = SyncRegistry::default();
        let mut r = status();
        let mut policy = PolicySnapshot {
            ssd_enabled: true,
            update_during_game: true,
            automatic_mode: false,
            cache_writable: false,
            lan_source: SOURCE_UNKNOWN,
            usb_source: SOURCE_UNKNOWN,
            lan_lanes: 4,
            usb_adaptive: SETTING_UNKNOWN,
            min_mib: 256,
            initial_mib: 256,
            max_mib: 32768,
        };
        let mut b = [0; MAX_BODY];
        let n = r.encode_with_policy(&policy, &mut b).unwrap();
        assert!(decode_request(&b[..n]).is_none());
        assert!(decode_report(&b[..n]).is_some());
        assert_eq!(engine.exchange(peer(), &b[..n], now).unwrap().command, CMD_NONE);
        let snap = engine.snapshot(now);
        assert_eq!(snap["latest"]["wire_version"], "MCS2");
        assert_eq!(snap["latest"]["policy"]["ssd_enabled"], true);
        assert_eq!(snap["latest"]["policy"]["cache_writable"], false);
        assert!(snap["latest"]["policy"].get("applied_revision").is_none());

        // Sequence identity covers the entire report, not only its MCS1 prefix.
        policy.update_during_game = false;
        let n = r.encode_with_policy(&policy, &mut b).unwrap();
        assert_eq!(engine.exchange(peer(), &b[..n], now).err(), Some(SyncError::Invalid));
        r.sequence += 1;
        let n = r.encode_with_policy(&policy, &mut b).unwrap();
        b[n - POLICY_LEN] |= 0x80;
        assert!(decode_report(&b[..n]).is_none());
        assert_eq!(engine.exchange(peer(), &b[..n], now).err(), Some(SyncError::Invalid));

        // A subsequent valid legacy heartbeat keeps the same session.
        assert_eq!(engine.exchange(peer(), &body(&r), now).unwrap().command, CMD_NONE);
        let snap = engine.snapshot(now);
        assert_eq!(snap["latest"]["wire_version"], "MCS1");
        assert!(snap["latest"]["policy"].is_null());
        assert_eq!(engine.len(), 1);
    }

    #[test]
    fn idle_capacity_command_ack_and_next_id() {
        let now = Instant::now();
        let mut engine = SyncRegistry::default();
        let mut r = status();
        let key = SyncKey::from_request(peer(), &r);

        assert_eq!(
            engine.exchange(peer(), &body(&r), now).unwrap().command,
            CMD_NONE
        );

        assert!(
            engine
                .issue(&key, CMD_SSD_CAPACITY, 32769, 3000, now)
                .is_none()
        );

        assert!(
            engine
                .issue(&key, CMD_SSD_CAPACITY, 128, 3000, now)
                .is_none()
        );

        let id = engine
            .issue(&key, CMD_SSD_CAPACITY, 2048, 3000, now)
            .unwrap();

        r.sequence += 1;

        let reply = engine.exchange(peer(), &body(&r), now).unwrap();

        assert_eq!(reply.command_id, id);
        assert_eq!(reply.argument, 2048);

        let retry = engine
            .exchange(peer(), &body(&r), now + Duration::from_millis(500))
            .unwrap();

        assert_eq!(retry.command_id, id);
        assert_eq!(retry.lease_ms, 2500);

        r.sequence += 1;
        r.ack_id = id;
        r.ack_state = ACK_DONE;

        assert_eq!(
            engine.exchange(peer(), &body(&r), now).unwrap().command,
            CMD_NONE
        );

        let next = engine
            .issue(&key, CMD_SSD_CAPACITY, 1024, 3000, now)
            .unwrap();

        assert!(next > id);
    }

    #[test]
    fn expiry_and_peer_isolation() {
        let now = Instant::now();
        let mut engine = SyncRegistry::default();
        let r = status();
        let b = body(&r);
        let key = SyncKey::from_request(peer(), &r);

        engine.exchange(peer(), &b, now).unwrap();

        let id = engine.issue(&key, CMD_SINGLE, 0, 1000, now).unwrap();

        let other: IpAddr = "127.0.0.2".parse().unwrap();

        assert_eq!(engine.exchange(other, &b, now).unwrap().command, CMD_NONE);

        assert_eq!(engine.exchange(peer(), &b, now).unwrap().command_id, id);

        assert_eq!(
            engine
                .exchange(peer(), &b, now + Duration::from_secs(2))
                .unwrap()
                .command,
            CMD_NONE
        );

        assert!(
            engine
                .issue(&key, CMD_DUAL, 0, 1000, now + ACTIVE_TIMEOUT)
                .is_none()
        );
    }

    #[test]
    fn older_sequence_and_changed_duplicate_rejected() {
        let now = Instant::now();
        let mut engine = SyncRegistry::default();
        let mut r = status();

        r.sequence = 2;
        engine.exchange(peer(), &body(&r), now).unwrap();

        r.active_mode = 1;

        assert_eq!(
            engine.exchange(peer(), &body(&r), now),
            Err(SyncError::Invalid)
        );

        r.sequence = 1;

        assert_eq!(
            engine.exchange(peer(), &body(&r), now),
            Err(SyncError::Invalid)
        );
    }

    #[test]
    fn reconnect_does_not_restore_stale_command() {
        let now = Instant::now();
        let mut engine = SyncRegistry::default();
        let mut r = status();
        let key = SyncKey::from_request(peer(), &r);

        engine.exchange(peer(), &body(&r), now).unwrap();

        engine.issue(
            &key, CMD_SINGLE, 0, 10000, now
        ).unwrap();

        r.sequence += 1;

        let after = now + ACTIVE_TIMEOUT;

        let reply = engine.exchange(
            peer(), &body(&r), after
        ).unwrap();

        assert_eq!(reply.command, CMD_NONE);

        let snap = engine.snapshot(after);

        assert_eq!(snap["active_sessions"], 1);
        assert_eq!(snap["latest"]["target_mib"], 256);
        assert!(snap["latest"]["free_bytes"].is_null());
    }

    #[test]
    fn preparation_rejects_overlapping_game_sessions() {
        let now = Instant::now();
        let mut registry = SyncRegistry::default();
        let game = status();

        registry.exchange(peer(), &body(&game), now).unwrap();

        let mut prep = game.clone();
        prep.session = 12;
        prep.active_mode = MODE_PREPARATION;
        prep.usb_state = USB_PREPARATION;
        prep.learning_mode = 0;

        assert_eq!(
            registry.exchange(peer(), &body(&prep), now),
            Err(SyncError::Invalid)
        );

        let later = now + ACTIVE_TIMEOUT;

        registry.exchange(peer(), &body(&prep), later).unwrap();

        let key = SyncKey::from_request(peer(), &prep);

        assert!(
            registry.issue(&key, CMD_DUAL, 0, 1000, later).is_none()
        );

        let inspect = BuildRequest {
            archive: prep.archive,
            session: prep.session,
            sequence: prep.sequence,
            action: BUILD_INSPECT,
            ticket: 0,
            start: 0,
        };

        assert_eq!(
            registry.build_session(peer(), &inspect, later),
            Some(key)
        );

        // A newly reported game prevents further preparation
        // authorization without rejecting the game's heartbeat.
        let mut next = game;
        next.session = 13;

        registry.exchange(
            peer(), &body(&next), later
        ).unwrap();

        assert!(
            registry.build_session(peer(), &inspect, later).is_none()
        );

        prep.sequence += 1;

        assert_eq!(
            registry.exchange(peer(), &body(&prep), later),
            Err(SyncError::Invalid)
        );
    }

    #[test]
    fn preparation_session_cannot_change_into_game_mode() {
        let now = Instant::now();
        let mut registry = SyncRegistry::default();
        let mut prep = status();

        prep.active_mode = MODE_PREPARATION;
        prep.usb_state = USB_PREPARATION;
        prep.learning_mode = 0;

        registry.exchange(peer(), &body(&prep), now).unwrap();

        prep.sequence += 1;
        prep.active_mode = 2;
        prep.usb_state = 2;

        assert_eq!(
            registry.exchange(peer(), &body(&prep), now),
            Err(SyncError::Invalid)
        );
    }

    #[test]
    fn preparation_inspection_rejected_for_dual_game() {
        let now = Instant::now();
        let mut registry = SyncRegistry::default();
        let game = status();

        registry.exchange(peer(), &body(&game), now).unwrap();

        let inspect = BuildRequest {
            archive: game.archive,
            session: game.session,
            sequence: game.sequence,
            action: BUILD_INSPECT,
            ticket: 0,
            start: 0,
        };

        assert!(registry.build_session(peer(), &inspect, now).is_none());
    }

    #[test]
    fn bounded_sessions() {
        let now = Instant::now();
        let mut engine = SyncRegistry::default();
        let mut r = status();

        for i in 1..=MAX_SESSIONS {
            r.session = i as u64;
            engine.exchange(peer(), &body(&r), now).unwrap();
        }

        r.session = MAX_SESSIONS as u64 + 1;

        assert_eq!(
            engine.exchange(peer(), &body(&r), now),
            Err(SyncError::Capacity)
        );

        assert_eq!(engine.len(), MAX_SESSIONS);

        engine.exchange(peer(), &body(&r), now + RETENTION).unwrap();

        assert_eq!(engine.len(), 1);
    }
}
