// SPDX-License-Identifier: GPL-3.0-or-later
//! Bounded CONTROL state. No access to DATA workers.

use crate::control_wire::*;
use crate::learning_session::SessionKey;
use std::collections::BTreeMap;
use std::net::IpAddr;
use std::time::{Duration, Instant};

/// Production registry accepts explicitly validated CONTROL wire versions.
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

/// Local management and peer-scoped console requests reach this parser.
/// Every change is bound to the exact active report, not a title guess.
#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct LiveSettingsRequest {
    session: String,
    archive: String,
    root: String,
    kind: String,
    usb_reader: Option<bool>,
    usb_filler: Option<bool>,
    ssd_assist: Option<bool>,
    lan_readers: Option<u32>,
    ssd_readers: Option<u32>,
    usb_readers: Option<u32>,
    adaptive: Option<bool>,
    min_mib: Option<u32>,
    initial_mib: Option<u32>,
    max_mib: Option<u32>,
    batch_windows: Option<u32>,
    lan_batch_mib: Option<u32>,
    lan_batch_windows: Option<u32>,
    usb2_reader: Option<bool>,
    usb2_readers: Option<u32>,
    usb2_adaptive: Option<bool>,
    usb2_min_mib: Option<u32>,
    usb2_initial_mib: Option<u32>,
    usb2_max_mib: Option<u32>,
    usb2_batch_windows: Option<u32>,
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
    pub fn accepts_io(&self,peer:IpAddr,report:&IoSnapshot,now:Instant)->bool{
        self.accepts_source_io(peer,report,now,false)
    }
    pub fn accepts_source_io(&self, peer: IpAddr, report: &IoSnapshot, now: Instant,multi:bool) -> bool {
        let mut matches = self.sessions.iter().filter(|(key, state)| {
            key.peer == peer
                && (decode_multi_status(&state.payload).is_some()==multi)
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

        // Preparation writes belong exclusively to an idle Manager session.
        // Allow legacy cancellation to release an outstanding reservation.
        if request.action != BUILD_CANCEL && report.active_mode != MODE_PREPARATION {
            return None;
        }

        if matches!(request.action,
            BUILD_BEGIN | BUILD_INSPECT | BUILD_SHRINK)
            && (
                report.usb_state != USB_PREPARATION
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
        self.snapshot_scoped(None, now)
    }

    fn snapshot_scoped(&self, peer: Option<IpAddr>, now: Instant) -> serde_json::Value {
        let retained = self.sessions.iter()
            .filter(|(k,s)| peer.is_none_or(|p| p == k.peer
                && (decode_engine_status(&s.payload).is_some() || decode_multi_status(&s.payload).is_some())
                && decode_report(&s.payload).is_some_and(|r| r.active_mode==2))
                && now.saturating_duration_since(s.touched) < RETENTION)
            .map(|(_,s)| s);

        let active_sessions = retained.clone()
            .filter(|s| {
                now.saturating_duration_since(s.touched) < ACTIVE_TIMEOUT
            })
            .count();

        let latest = retained.filter(|s| peer.is_none()
                || (active_sessions==1 && now.saturating_duration_since(s.touched)<ACTIVE_TIMEOUT))
            .max_by_key(|s| s.touched)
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
                    "pending_id": s.pending.filter(|p| p.expires > now).map(|p| p.id.to_string()),
                    "pending_command": s.pending.filter(|p| p.expires > now).map(|p| p.command),
                    "wire_version": if decode_multi_status(&s.payload).is_some() {"MCS6"}
                    else if decode_engine_status(&s.payload).is_some() {
                        if s.payload.get(..4)==Some(&b"MCS5"[..]) {"MCS5"} else {"MCS3"}
                    }
                        else if decode_policy_request(&s.payload).is_some() { "MCS2" } else { "MCS1" },
                    "engine": decode_multi_status(&s.payload).map(|v|{
                        let [a,b]=v.requested.usb;
                        serde_json::json!({
                            "lan_readers":a.lan,"lan_assigned":v.assigned[0],"capacity":v.capacity,
                            "usb_reader":a.usb_reader,"usb_readers":a.usb,"usb_assigned":v.assigned[1],
                            "adaptive":a.adaptive,"min_mib":a.min_mib,"initial_mib":a.initial_mib,"max_mib":a.max_mib,"batch_windows":a.batch_windows,
                            "lan_batch_mib":v.requested.lan_batch_mib,"lan_batch_windows":v.requested.lan_batch_windows,
                            "usb2_reader":b.usb_reader,"usb2_readers":b.usb,"usb2_assigned":v.assigned[2],
                            "usb2_adaptive":b.adaptive,"usb2_min_mib":b.min_mib,"usb2_initial_mib":b.initial_mib,"usb2_max_mib":b.max_mib,"usb2_batch_windows":b.batch_windows,
                            "usb_present":v.present,"usb_healthy":v.healthy
                        })
                    }).or_else(||decode_engine_status(&s.payload).map(|v| serde_json::json!({
                        "lan_readers":v.requested.lan, "ssd_readers":v.requested.ssd, "usb_readers":v.requested.usb,
                        "usb_reader":v.requested.usb_reader, "usb_filler":v.requested.usb_filler, "ssd_assist":v.requested.ssd_assist,
                        "adaptive":v.requested.adaptive, "min_mib":v.requested.min_mib,
                        "initial_mib":v.requested.initial_mib, "max_mib":v.requested.max_mib, "batch_windows":v.requested.batch_windows,
                        "lan_assigned":v.lan, "ssd_assigned":v.ssd, "usb_assigned":v.usb, "capacity":v.capacity
                    }))),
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

    /// Queue a bounded, one-shot live command for the exact selected session.
    /// No DATA I/O, implicit re-targeting, or cancellation of another command.
    pub fn issue_live_settings(
        &mut self, body: &[u8], now: Instant,
    ) -> std::io::Result<serde_json::Value> {
        self.issue_live_settings_scoped(body, None, now)
    }

    /// The console uses its existing CONTROL allowlist and can only inspect
    /// or change its own active network session, never another peer's title.
    pub fn engine_exchange(&mut self, peer: IpAddr, body: &[u8], now: Instant)
        -> std::io::Result<serde_json::Value> {
        if body == b"GET" { return Ok(self.snapshot_scoped(Some(peer),now)); }
        self.issue_live_settings_scoped(body, Some(peer), now)
    }

    fn issue_live_settings_scoped(&mut self, body: &[u8], peer:Option<IpAddr>, now:Instant)
        -> std::io::Result<serde_json::Value> {
        use std::io::{Error, ErrorKind};
        let invalid = || Error::new(ErrorKind::InvalidInput, "Invalid live settings");
        let unavailable = || Error::new(ErrorKind::WouldBlock,
            "Session changed, unsupported mode, or another command is pending");
        if body.is_empty() || body.len() > 8192 { return Err(invalid()); }
        let req: LiveSettingsRequest = serde_json::from_slice(body).map_err(|_| invalid())?;
        let session = req.session.parse::<u64>().map_err(|_| invalid())?;
        if session == 0 || session.to_string() != req.session
            || req.archive.len() != 32 || !req.archive.bytes().all(|c| c.is_ascii_hexdigit())
            || req.root.is_empty() || req.root.len() > MAX_BODY {
            return Err(invalid());
        }
        if peer.is_some() && !matches!(req.kind.as_str(),"engine_tuning"|"multi_tuning") { return Err(invalid()); }
        if req.usb_filler == Some(true) {
            return Err(Error::new(ErrorKind::InvalidInput,"SSD filling is available only outside gameplay"));
        }
        let no_engine_fields = req.usb_readers.is_none() && req.adaptive.is_none()
            && req.min_mib.is_none() && req.initial_mib.is_none() && req.max_mib.is_none() && req.batch_windows.is_none();
        let second_fields=req.lan_batch_mib.is_some()||req.lan_batch_windows.is_some()||req.usb2_reader.is_some()||req.usb2_readers.is_some()||req.usb2_adaptive.is_some()
            ||req.usb2_min_mib.is_some()||req.usb2_initial_mib.is_some()||req.usb2_max_mib.is_some()||req.usb2_batch_windows.is_some();
        if second_fields && req.kind!="multi_tuning"{return Err(invalid());}
        let (command, argument) = match req.kind.as_str() {
            "multi_tuning" if req.ssd_readers.is_none() && req.ssd_assist.is_none() && req.usb_filler.is_none() => {
                let a=EngineTuning{lan:req.lan_readers.ok_or_else(invalid)?,ssd:1,usb:req.usb_readers.ok_or_else(invalid)?,
                    usb_reader:req.usb_reader.ok_or_else(invalid)?,ssd_assist:false,usb_filler:false,
                    adaptive:req.adaptive.ok_or_else(invalid)?,min_mib:req.min_mib.ok_or_else(invalid)?,
                    initial_mib:req.initial_mib.ok_or_else(invalid)?,max_mib:req.max_mib.ok_or_else(invalid)?,batch_windows:req.batch_windows.ok_or_else(invalid)?};
                let b=EngineTuning{usb:req.usb2_readers.ok_or_else(invalid)?,usb_reader:req.usb2_reader.ok_or_else(invalid)?,
                    adaptive:req.usb2_adaptive.ok_or_else(invalid)?,min_mib:req.usb2_min_mib.ok_or_else(invalid)?,
                    initial_mib:req.usb2_initial_mib.ok_or_else(invalid)?,max_mib:req.usb2_max_mib.ok_or_else(invalid)?,
                    batch_windows:req.usb2_batch_windows.ok_or_else(invalid)?,..a};
                (CMD_MULTI_TUNING,MultiTuning{usb:[a,b],lan_batch_mib:req.lan_batch_mib.ok_or_else(invalid)?,lan_batch_windows:req.lan_batch_windows.ok_or_else(invalid)?}.encode().ok_or_else(invalid)?)
            },
            "engine_tuning" => (CMD_ENGINE_TUNING, EngineTuning {
                lan:req.lan_readers.ok_or_else(invalid)?, ssd:req.ssd_readers.ok_or_else(invalid)?,
                usb:req.usb_readers.ok_or_else(invalid)?, usb_reader:req.usb_reader.ok_or_else(invalid)?,
                usb_filler:false, ssd_assist:req.ssd_assist.ok_or_else(invalid)?,
                adaptive:req.adaptive.ok_or_else(invalid)?, min_mib:req.min_mib.ok_or_else(invalid)?,
                initial_mib:req.initial_mib.ok_or_else(invalid)?, max_mib:req.max_mib.ok_or_else(invalid)?, batch_windows:req.batch_windows.unwrap_or(8),
            }.encode().ok_or_else(invalid)?),
            "source_roles" if no_engine_fields && req.lan_readers.is_none() && req.ssd_readers.is_none() => (
                CMD_SOURCE_ROLES,
                encode_source_roles(req.usb_reader.ok_or_else(invalid)?,
                    false, req.ssd_assist.ok_or_else(invalid)?),
            ),
            "reader_limits" if no_engine_fields && req.usb_reader.is_none() && req.usb_filler.is_none()
                && req.ssd_assist.is_none() => (
                CMD_READER_LIMITS,
                encode_reader_limits(req.lan_readers.ok_or_else(invalid)?,
                    req.ssd_readers.ok_or_else(invalid)?).ok_or_else(invalid)?,
            ),
            _ => return Err(invalid()),
        };

        // Refuse ambiguous sessions and stale dashboard selections.
        let mut matching = self.sessions.iter().filter(|(k, s)| {
            peer.is_none_or(|p| p == k.peer)
                && k.session.session == session && k.session.root.as_slice() == req.root.as_bytes()
                && k.session.archive.iter().map(|b| format!("{b:02x}"))
                    .collect::<Vec<_>>().join("") == req.archive
                && now.saturating_duration_since(s.touched) < ACTIVE_TIMEOUT
        });
        let (k, s) = matching.next().ok_or_else(unavailable)?;
        if matching.next().is_some() { return Err(unavailable()); }
        let (report, _) = decode_policy_request(&s.payload).ok_or_else(unavailable)?;
        if command==CMD_MULTI_TUNING{
            let status=decode_multi_status(&s.payload).ok_or_else(unavailable)?;
            let requested=MultiTuning::decode(argument).ok_or_else(invalid)?.wanted();
            if requested.iter().sum::<u32>()>u32::from(status.capacity)
                || (0..2).any(|i|requested[i+1]!=0 && status.healthy&(1<<i)==0){
                return Err(Error::new(ErrorKind::InvalidInput,"Requested source unavailable or reader capacity exceeded"));
            }
        }
        if command == CMD_ENGINE_TUNING {
            let status = decode_engine_status(&s.payload).ok_or_else(unavailable)?;
            let t = EngineTuning::decode(argument).ok_or_else(invalid)?;
            if argument > u64::from(u16::MAX) && s.payload.get(..4) != Some(&b"MCS5"[..]) {
                return Err(Error::new(ErrorKind::InvalidInput,"Expanded USB batching requires the newer runtime"));
            }
            let total = t.lan + if t.ssd_assist { t.ssd } else {0}
                + if t.usb_reader {t.usb} else {0};
            if total > u32::from(status.capacity) {
                return Err(Error::new(ErrorKind::InvalidInput,"Requested readers exceed runtime capacity"));
            }
        }
        if report.active_mode != 2 || s.pending.is_some_and(|p| p.expires > now)
            || self.plan_session(k.peer, &k.session.archive, &k.session.root, now)
                != Some(k.session.clone()) {
            return Err(unavailable());
        }
        let key = k.clone();
        let lease_ms = 3000;
        let id = self.issue(&key, command, argument, lease_ms, now)
            .ok_or_else(unavailable)?;
        Ok(serde_json::json!({
            "session": req.session, "command_id": id.to_string(),
            "lease_ms": lease_ms, "queued": true
        }))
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

    /// Internal server API only. Requests must pass scoped admission before issuing.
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
        // Do not mix the legacy SSD protocol with the new independent USB sources.
        if (decode_multi_status(&s.payload).is_some())!=(command==CMD_MULTI_TUNING){return None;}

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
    fn local_live_settings_are_session_bound_and_acknowledged() {
        let now = Instant::now();
        let mut engine = SyncRegistry::default();
        let mut r = status();
        let policy = PolicySnapshot {
            ssd_enabled: true, update_during_game: true, automatic_mode: false,
            cache_writable: false, lan_source: SOURCE_UNKNOWN,
            usb_source: SOURCE_UNKNOWN, lan_lanes: 4, usb_adaptive: SETTING_UNKNOWN,
            min_mib: 256, initial_mib: 256, max_mib: 32768,
        };
        let mut b = [0; MAX_BODY];
        let n = r.encode_with_policy(&policy, &mut b).unwrap();
        engine.exchange(peer(), &b[..n], now).unwrap();
        let mut req = serde_json::json!({
            "session":"11","archive":"07".repeat(16),"root":"fixture",
            "kind":"reader_limits","lan_readers":4,"ssd_readers":0
        });
        let data = |v: &serde_json::Value| serde_json::to_vec(v).unwrap();
        assert_eq!(engine.issue_live_settings(&data(&req), now).unwrap_err().kind(),
            std::io::ErrorKind::InvalidInput);
        req["ssd_readers"] = serde_json::json!(2);
        let id = engine.issue_live_settings(&data(&req), now).unwrap();
        assert_eq!(id["command_id"], "1");
        assert!(engine.issue_live_settings(&data(&req), now).is_err());
        let reply = engine.exchange(peer(), &b[..n], now).unwrap();
        assert_eq!(reply.command, CMD_READER_LIMITS);
        assert_eq!(decode_reader_limits(reply.argument), Some((4,2)));
        r.sequence += 1; r.ack_id = reply.command_id; r.ack_state = ACK_DONE;
        let n = r.encode_with_policy(&policy, &mut b).unwrap();
        assert_eq!(engine.exchange(peer(), &b[..n], now).unwrap().command, CMD_NONE);
        assert_eq!(engine.snapshot(now)["latest"]["ack_state"], ACK_DONE);
        req = serde_json::json!({
            "session":"11","archive":"07".repeat(16),"root":"fixture",
            "kind":"source_roles","usb_reader":true,"usb_filler":true,"ssd_assist":true
        });
        assert!(engine.issue_live_settings(&data(&req),now).is_err());
        req["usb_filler"]=serde_json::json!(false);
        let id = engine.issue_live_settings(&data(&req), now).unwrap();
        assert_eq!(id["command_id"], "2");
        assert_eq!(engine.exchange(peer(), &b[..n], now).unwrap().command, CMD_SOURCE_ROLES);
        req["session"] = serde_json::json!("12");
        assert!(engine.issue_live_settings(&data(&req), now).is_err());
        req["session"] = serde_json::json!("11");
        assert!(engine.issue_live_settings(&data(&req), now+ACTIVE_TIMEOUT).is_err());
    }

    #[test]
    fn multi_tuning_requires_healthy_sources_and_exact_session(){
        let now=Instant::now();
        let mut engine=SyncRegistry::default();
        let r=SyncRequest{learning_mode:0,used_blocks:UNKNOWN_U32,min_mib:UNKNOWN_U32,
            target_mib:UNKNOWN_U32,max_mib:UNKNOWN_U32,..status()};
        let p=PolicySnapshot{ssd_enabled:false,update_during_game:false,automatic_mode:false,cache_writable:false,
            lan_source:SOURCE_UNKNOWN,usb_source:SOURCE_UNKNOWN,lan_lanes:2,usb_adaptive:SETTING_UNKNOWN,
            min_mib:UNKNOWN_U32,initial_mib:UNKNOWN_U32,max_mib:UNKNOWN_U32};
        let a=EngineTuning{lan:2,ssd:1,usb:2,usb_reader:true,usb_filler:false,ssd_assist:false,
            adaptive:false,min_mib:4,initial_mib:8,max_mib:32,batch_windows:8};
        let status=MultiStatus{requested:MultiTuning{usb:[a,a],lan_batch_mib:1,lan_batch_windows:1},assigned:[2,2,2],capacity:8,present:3,healthy:3};
        let mut b=[0;MAX_BODY];let n=r.encode_with_multi(&p,&status,&mut b).unwrap();
        engine.exchange(peer(),&b[..n],now).unwrap();
        assert_eq!(engine.snapshot(now)["latest"]["wire_version"],"MCS6");
        let mut req=serde_json::json!({"session":"11","archive":"07".repeat(16),"root":"fixture",
            "kind":"multi_tuning","lan_batch_mib":4,"lan_batch_windows":16,"lan_readers":4,"usb_readers":4,"usb_reader":true,
            "adaptive":false,"min_mib":4,"initial_mib":24,"max_mib":32,"batch_windows":24,
            "usb2_readers":2,"usb2_reader":true,"usb2_adaptive":true,
            "usb2_min_mib":1,"usb2_initial_mib":12,"usb2_max_mib":16,"usb2_batch_windows":12});
        let data=|v:&serde_json::Value|serde_json::to_vec(v).unwrap();
        assert!(engine.issue_live_settings(&data(&req),now).is_err());
        req["lan_readers"]=serde_json::json!(2);
        let other:IpAddr="192.0.2.123".parse().unwrap();
        assert!(engine.engine_exchange(other,&data(&req),now).is_err());
        assert!(engine.engine_exchange(peer(),&data(&req),now).is_ok());
        let reply=engine.exchange(peer(),&b[..n],now).unwrap();
        assert_eq!(reply.command,CMD_MULTI_TUNING);
        let result=MultiTuning::decode(reply.argument).unwrap();
        assert_eq!(result.wanted(),[2,4,2]);
        assert_eq!(result.usb[0].initial_mib,24);
        assert_eq!(result.usb[1].initial_mib,12);
    }

    #[test]
    fn engine_tuning_is_capacity_and_peer_scoped() {
        let now=Instant::now();
        let mut engine=SyncRegistry::default();
        let r=status();
        let p=PolicySnapshot { ssd_enabled:true, update_during_game:false, automatic_mode:false,
            cache_writable:false, lan_source:SOURCE_UNKNOWN, usb_source:SOURCE_UNKNOWN,
            lan_lanes:2, usb_adaptive:1, min_mib:256, initial_mib:256,max_mib:32768 };
        let requested=EngineTuning {lan:2,ssd:2,usb:2,usb_reader:true,usb_filler:false,
            ssd_assist:true,adaptive:true,min_mib:1,initial_mib:2,max_mib:32,batch_windows:24};
        let e=EngineStatus {requested,lan:2,ssd:2,usb:2,capacity:8};
        let mut b=[0;MAX_BODY];
        let n=r.encode_with_engine(&p,&e,&mut b).unwrap();
        engine.exchange(peer(),&b[..n],now).unwrap();
        assert_eq!(engine.snapshot(now)["latest"]["wire_version"],"MCS5");
        assert_eq!(engine.snapshot(now)["latest"]["engine"]["capacity"],8);
        let other:IpAddr="192.0.2.123".parse().unwrap();
        assert_eq!(engine.engine_exchange(other,b"GET",now).unwrap()["active_sessions"],0);
        let mut req=serde_json::json!({"session":"11","archive":"07".repeat(16),"root":"fixture",
            "kind":"engine_tuning","lan_readers":4,"ssd_readers":4,"usb_readers":4,
            "usb_reader":true,"usb_filler":false,"ssd_assist":true,"adaptive":true,
            "min_mib":12,"initial_mib":24,"max_mib":32,"batch_windows":28});
        assert!(engine.issue_live_settings(&serde_json::to_vec(&req).unwrap(),now).is_err());
        req["lan_readers"]=serde_json::json!(2); req["ssd_readers"]=serde_json::json!(2);
        let body=serde_json::to_vec(&req).unwrap();
        assert!(engine.engine_exchange(other,&body,now).is_err());
        assert!(engine.engine_exchange(peer(),&body,now).is_ok());
        let reply=engine.exchange(peer(),&b[..n],now).unwrap();
        assert_eq!(reply.command,CMD_ENGINE_TUNING);
        let t=EngineTuning::decode(reply.argument).unwrap();
        assert_eq!((t.usb,t.min_mib,t.initial_mib,t.max_mib,t.batch_windows),(4,12,24,32,28));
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
        let mut begin=inspect;
        begin.action=BUILD_BEGIN;
        assert!(registry.build_session(peer(),&begin,now).is_none());
        let mut renew=inspect;
        renew.action=BUILD_RENEW;
        renew.ticket=1;
        assert!(registry.build_session(peer(),&renew,now).is_none());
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
