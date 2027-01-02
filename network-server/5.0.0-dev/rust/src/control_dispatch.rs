// SPDX-License-Identifier: GPL-3.0-or-later

use crate::dispatch::{Operation, classify};
use crate::protocol::Request;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ControlOperation {
    Telemetry,
    SsdPlan,
    Sync,
    Inventory,
    Build,
    SsdSettings,
    EngineSettings,
}

pub fn classify_control(request: &Request) -> Result<Option<ControlOperation>, u32> {
    if request.op == crate::protocol::OP_ENGINE_SETTINGS {
        return if request.offset==0 && request.length==0 && !request.payload.is_empty()
            && request.payload.len() <= crate::control_wire::MAX_BODY {
            Ok(Some(ControlOperation::EngineSettings))
        } else { Err(crate::protocol::STATUS_INVALID) };
    }
    if request.op == crate::protocol::OP_SSD_SETTINGS {
        return if request.offset == 0 && request.length == 0
            && !request.payload.is_empty()
            && request.payload.len() <= crate::ssd_settings::MAX_REQUEST
        {
            Ok(Some(ControlOperation::SsdSettings))
        } else {
            Err(crate::protocol::STATUS_INVALID)
        };
    }
    if request.op == crate::protocol::OP_SSD_BUILD {
        return if request.offset == 0
            && request.length == 0
            && crate::control_wire::decode_build_request(
                &request.payload
            ).is_some()
        {
            Ok(Some(ControlOperation::Build))
        } else {
            Err(crate::protocol::STATUS_INVALID)
        };
    }

    if request.op == crate::protocol::OP_SSD_INVENTORY {
        return if request.offset == 0
            && request.length == 0
            && crate::control_wire::decode_inventory(&request.payload).is_some()
        {
            Ok(Some(ControlOperation::Inventory))
        } else {
            Err(crate::protocol::STATUS_INVALID)
        };
    }

    if request.op == crate::protocol::OP_CONTROL_SYNC {
        return if request.offset == 0
            && request.length == 0
            && crate::control_sync::decode_report(&request.payload).is_some()
        {
            Ok(Some(ControlOperation::Sync))
        } else {
            Err(crate::protocol::STATUS_INVALID)
        };
    }

    match classify(request)? {
        Operation::Telemetry => Ok(Some(ControlOperation::Telemetry)),
        Operation::SsdPlan => Ok(Some(ControlOperation::SsdPlan)),
        _ => Ok(None),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::*;

    fn request(op: u32, payload: Vec<u8>) -> Request {
        Request {
            op,
            id: 1,
            offset: 0,
            length: 0,
            payload,
        }
    }

    #[test]
    fn telemetry_is_control() {
        let r = request(OP_TELEMETRY, vec![1]);

        assert_eq!(classify_control(&r), Ok(Some(ControlOperation::Telemetry)));
    }

    #[test]
    fn ssd_plan_is_control() {
        let r = request(OP_SSD_PLAN, vec![1]);

        assert_eq!(classify_control(&r), Ok(Some(ControlOperation::SsdPlan)));
    }

    #[test]
    fn legacy_read_is_not_control() {
        let r = request(OP_READ, b"test.pak".to_vec());

        assert_eq!(classify_control(&r), Ok(None));
    }

    #[test]
    fn legacy_stats_is_not_control() {
        let r = request(OP_STATS, Vec::new());

        assert_eq!(classify_control(&r), Ok(None));
    }

    #[test]
    fn malformed_control_is_rejected() {
        for op in [OP_TELEMETRY, OP_SSD_PLAN] {
            let r = request(op, Vec::new());

            assert_eq!(classify_control(&r), Err(STATUS_INVALID));
        }
    }

    #[test]
    fn invalid_control_offset_is_rejected() {
        let mut r = request(OP_TELEMETRY, vec![1]);

        r.offset = 1;

        assert_eq!(classify_control(&r), Err(STATUS_INVALID));
    }
}

use crate::data_dispatch::Reply;
use crate::protocol::{STATUS_INVALID, STATUS_IO, STATUS_OVERFLOW};
use crate::telemetry_queue::{MAX_EVENT_BYTES, SubmitResult, TelemetrySender};

#[derive(Clone)]
pub struct ControlDispatcher {
    readers_only:bool,
    telemetry: TelemetrySender,
    settings: Option<std::sync::Arc<crate::ssd_settings::Store>>,
    sync: std::sync::Arc<std::sync::Mutex<crate::control_sync::SyncRegistry>>,
    planner: Option<std::sync::Arc<std::sync::Mutex<crate::live_telemetry::LiveTelemetry>>>,
    inventory: Option<(
        std::sync::Arc<std::sync::Mutex<crate::persistent_learning::InventoryStore>>,
        std::sync::Arc<
            dyn Fn() -> std::sync::Arc<crate::catalogue::Catalogue>
                + Send + Sync
        >,
    )>,
}

impl ControlDispatcher {
    pub fn new(telemetry: TelemetrySender) -> Self {
        Self {
            readers_only:false,
            telemetry,
            settings: None,
            sync: Default::default(),
            planner: None,
            inventory: None,
        }
    }

    pub fn readers_only(mut self)->Self{self.readers_only=true;self}
    pub fn with_ssd_settings(mut self, store: std::sync::Arc<crate::ssd_settings::Store>) -> Self {
        self.settings = Some(store);
        self
    }

    pub fn with_ssd_planner(
        mut self,
        planner: std::sync::Arc<
            std::sync::Mutex<crate::live_telemetry::LiveTelemetry>
        >,
    ) -> Self {
        self.planner = Some(planner);
        self
    }

    pub fn with_ssd_inventory(
        mut self,
        store: std::sync::Arc<
            std::sync::Mutex<crate::persistent_learning::InventoryStore>
        >,
        snapshot: impl Fn() -> std::sync::Arc<crate::catalogue::Catalogue>
            + Send + Sync + 'static,
    ) -> Self {
        self.inventory = Some((
            store,
            std::sync::Arc::new(snapshot),
        ));

        self
    }

    pub fn sync_registry(
        &self,
    ) -> std::sync::Arc<std::sync::Mutex<crate::control_sync::SyncRegistry>> {
        std::sync::Arc::clone(&self.sync)
    }

    /// CONTROL handler only: validated stream input, no synchronous reply.
    /// Full queues keep their existing separate overflow counters.
    pub(crate) fn submit_stream(&self, body: Vec<u8>) -> SubmitResult {
        if self.readers_only { return SubmitResult::Invalid; }
        self.telemetry.submit(body)
    }

    pub fn execute(&self, request: Request) -> Reply {
        self.execute_from(
            request,
            std::net::IpAddr::V4(std::net::Ipv4Addr::LOCALHOST),
        )
    }

    pub fn execute_from(
        &self,
        request: Request,
        peer: std::net::IpAddr,
    ) -> Reply {
        if self.readers_only && matches!(classify_control(&request),
            Ok(Some(ControlOperation::SsdPlan|ControlOperation::Inventory|ControlOperation::Build))){
            return Reply::error(STATUS_INVALID);
        }
        match classify_control(&request) {
            Ok(Some(ControlOperation::EngineSettings)) => {
                // Read-only monitor query. No policy changes, no learning events.
                if let Some(root) = request.payload.strip_prefix(b"GET_IO\0") {
                    if root.is_empty() || root.len() > 4000 { return Reply::error(STATUS_INVALID); }
                    let Some(planner) = &self.planner else { return Reply::error(STATUS_INVALID); };
                    let Ok(engine) = planner.try_lock() else { return Reply::error(STATUS_OVERFLOW); };
                    let Some((sample, multi)) = engine.monitor_sample() else {
                        return Reply::ok(0, br#"{"available":false}"#.to_vec());
                    };
                    let Ok(registry) = self.sync.try_lock() else { return Reply::error(STATUS_OVERFLOW); };
                    let now = std::time::Instant::now();
                    let valid = registry.accepts_source_io(peer, sample, now, multi)
                        && registry.plan_session(peer, &sample.archive, root, now)
                            .is_some_and(|key| key.session == sample.session);
                    drop(registry);
                    if !valid { return Reply::ok(0, br#"{"available":false}"#.to_vec()); }
                    let summary = engine.io_summary();
                    drop(engine);
                    return match serde_json::to_vec(&summary) {
                        Ok(data) if data.len() <= crate::control_wire::MAX_BODY => Reply::ok(0,data),
                        _ => Reply::error(STATUS_OVERFLOW),
                    };
                }
                let Ok(mut registry)=self.sync.try_lock() else { return Reply::error(STATUS_OVERFLOW); };
                match registry.engine_exchange(peer,&request.payload,std::time::Instant::now())
                    .and_then(|v| serde_json::to_vec(&v).map_err(std::io::Error::other)) {
                    Ok(body) if body.len() <= crate::control_wire::MAX_BODY => Reply::ok(0,body),
                    Ok(_) => Reply::error(STATUS_OVERFLOW),
                    Err(e) => Reply::from_io(e),
                }
            }
            Ok(Some(ControlOperation::SsdSettings)) => {
                let Some(store) = self.settings.as_ref() else { return Reply::error(STATUS_INVALID); };
                match store.exchange(&request.payload)
                    .and_then(|v| serde_json::to_vec(&v).map_err(std::io::Error::other))
                {
                    Ok(body) => Reply::ok(0, body),
                    Err(e) => Reply::from_io(e),
                }
            }
            Ok(Some(ControlOperation::Telemetry)) => {
                // Latest-value base measurement bypasses the potentially
                // backlogged learning queue. Never wait for the planner.
                if crate::control_wire::is_io_snapshot(&request.payload) {
                    let Some(report) = crate::control_wire::IoSnapshot::decode(&request.payload)
                    else { return Reply::error(STATUS_INVALID); };
                    let accepted = match self.sync.try_lock() {
                        Ok(registry) => registry.accepts_source_io(
                            peer, &report, std::time::Instant::now(),request.payload.starts_with(b"MIO3")
                        ),
                        Err(_) => return Reply::error(STATUS_OVERFLOW),
                    };
                    if !accepted {
                        return Reply::error(STATUS_INVALID);
                    }
                    let Some(planner) = self.planner.as_ref() else {
                        return Reply::error(STATUS_INVALID);
                    };
                    return match planner.try_lock() {
                        Ok(mut engine) => match engine.process(&request.payload) {
                            Ok(()) => Reply::ok(0, Vec::new()),
                            Err(_) => Reply::error(STATUS_INVALID),
                        },
                        Err(_) => Reply::error(STATUS_OVERFLOW),
                    };
                }
                if self.readers_only{return Reply::error(STATUS_INVALID);}
                // MTS3 is reserved for the validated server-side stream
                // adapter. An OP9 client cannot spoof stream provenance.
                if request.payload.len() > MAX_EVENT_BYTES
                    || request.payload.starts_with(b"MTS3")
                    || request.payload.starts_with(crate::control_stream::USB_DIAGNOSTIC_MAGIC)
                {
                    return Reply::error(STATUS_INVALID);
                }

                match self.telemetry.submit(request.payload) {
                    SubmitResult::Accepted => Reply::ok(0, Vec::new()),

                    SubmitResult::Full => Reply::error(STATUS_OVERFLOW),

                    SubmitResult::Invalid => Reply::error(STATUS_INVALID),

                    SubmitResult::Closed => Reply::error(STATUS_IO),
                }
            }

            Ok(Some(ControlOperation::SsdPlan)) => {
                let Some(query) =
                    crate::ssd_plan_service::decode_request(&request.payload)
                else {
                    return Reply::error(STATUS_INVALID);
                };

                let Some(planner) = self.planner.as_ref() else {
                    return Reply::error(STATUS_INVALID);
                };

                let now = std::time::Instant::now();

                let key = {
                    let Ok(registry) = self.sync.try_lock() else {
                        return Reply::error(STATUS_OVERFLOW);
                    };

                    registry.plan_session(
                        peer, &query.archive, query.root, now
                    )
                };

                let Some(key) = key else {
                    return Reply::error(STATUS_INVALID);
                };

                let Ok(mut engine) = planner.try_lock() else {
                    return Reply::error(STATUS_OVERFLOW);
                };

                match engine.ssd_page(
                    &key, query.start, query.map_blocks, now
                ) {
                    Some(body) => Reply::ok(0, body),
                    None => Reply::error(STATUS_INVALID),
                }
            }

            Ok(Some(ControlOperation::Build)) => {
                let Some(build) =
                    crate::control_wire::decode_build_request(
                        &request.payload
                    )
                else {
                    return Reply::error(STATUS_INVALID);
                };

                let Some(planner) = self.planner.as_ref() else {
                    return Reply::error(STATUS_INVALID);
                };

                let now = std::time::Instant::now();

                let key = {
                    let Ok(registry) = self.sync.try_lock() else {
                        return Reply::error(STATUS_OVERFLOW);
                    };

                    registry.build_session(peer, &build, now)
                };

                let Some(key) = key else {
                    return Reply::error(STATUS_INVALID);
                };

                if build.action == crate::control_wire::BUILD_SHRINK {
                    use crate::control_wire::*;

                    let Some((store, snapshot)) = self.inventory.as_ref() else {
                        return Reply::error(STATUS_INVALID);
                    };

                    let deadline = {
                        let Ok(mut engine) = planner.try_lock() else {
                            return Reply::error(STATUS_OVERFLOW);
                        };

                        let Some(deadline) = engine.ssd_reserve_shrink(
                            &key.session,
                            build.sequence,
                            std::time::Instant::now(),
                        ) else {
                            return Reply::error(STATUS_INVALID);
                        };

                        deadline
                    };

                    // No planner or registry lock held during disk I/O.
                    let reservation = {
                        let Ok(mut store) = store.try_lock() else {
                            return Reply::error(STATUS_OVERFLOW);
                        };

                        let catalogue = snapshot();

                        match store.reserve_shrink_for_report(
                            &catalogue,
                            &key,
                            build.sequence,
                            std::time::Instant::now(),
                            deadline,
                        ) {
                            Ok(value) => value,

                            Err(e) if e.kind() ==
                                std::io::ErrorKind::InvalidData =>
                            {
                                return Reply::error(STATUS_INVALID);
                            }

                            Err(_) => {
                                return Reply::error(STATUS_IO);
                            }
                        }
                    };

                    let lease_ms = if reservation.rows.is_empty() {
                        0
                    } else {
                        let remaining = deadline
                            .saturating_duration_since(
                                std::time::Instant::now()
                            )
                            .as_millis()
                            .min(u128::from(SHRINK_LEASE_MS))
                            as u32;

                        if remaining == 0 {
                            return Reply::error(STATUS_INVALID);
                        }

                        remaining
                    };

                    let grant = ShrinkGrant {
                        sequence: build.sequence,
                        base_used: reservation.base_used,
                        target_mib: reservation.target_mib,
                        lease_ms,
                        rows: &reservation.rows,
                    };

                    let mut body = vec![0; SHRINK_REPLY_MAX];

                    return match grant.encode(&mut body) {
                        Some(n) => {
                            body.truncate(n);
                            Reply::ok(0, body)
                        }
                        None => Reply::error(STATUS_INVALID),
                    };
                }

                if build.action == crate::control_wire::BUILD_INSPECT {
                    let Some((store, _)) = self.inventory.as_ref() else {
                        return Reply::error(STATUS_INVALID);
                    };

                    let Ok(store) = store.try_lock() else {
                        return Reply::error(STATUS_OVERFLOW);
                    };

                    return match store.preparation_status_for_report(
                        &key, build.sequence, now,
                    ).and_then(|status| status.encode()) {
                        Some(body) => Reply::ok(0, body.to_vec()),
                        None => Reply::error(STATUS_INVALID),
                    };
                }

                let rows = if build.action
                    == crate::control_wire::BUILD_BEGIN
                {
                    let Some((store, _)) = self.inventory.as_ref() else {
                        return Reply::error(STATUS_INVALID);
                    };

                    let Ok(store) = store.try_lock() else {
                        return Reply::error(STATUS_OVERFLOW);
                    };

                    store.prepared_rows_for_report(
                        &key, build.sequence, now,
                    )
                } else {
                    None
                };

                // Registry and inventory locks have both been released.
                let Ok(mut engine) = planner.try_lock() else {
                    return Reply::error(STATUS_OVERFLOW);
                };

                match engine.ssd_prepared_exchange(
                    &key.session,
                    peer,
                    &build,
                    rows,
                    std::time::Instant::now(),
                ) {
                    Some(body) => Reply::ok(0, body),

                    None => Reply::error(STATUS_INVALID),
                }
            }

            Ok(Some(ControlOperation::Inventory)) => {
                let Some(page) =
                    crate::control_wire::decode_inventory(&request.payload)
                else {
                    return Reply::error(STATUS_INVALID);
                };

                let Some((store, snapshot)) = self.inventory.as_ref() else {
                    return Reply::error(STATUS_INVALID);
                };

                let now = std::time::Instant::now();

                let key = {
                    let Ok(registry) = self.sync.try_lock() else {
                        return Reply::error(STATUS_OVERFLOW);
                    };

                    registry.inventory_session(peer, &page, now)
                };

                let Some(key) = key else {
                    return Reply::error(STATUS_INVALID);
                };

                // No registry or live planner lock during filesystem I/O.
                let Ok(mut store) = store.try_lock() else {
                    return Reply::error(STATUS_OVERFLOW);
                };

                let catalogue = snapshot();

                match store.accept(&catalogue, &key, &page, now) {
                    Ok(next) => Reply::ok(0, next.to_be_bytes().to_vec()),

                    Err(e) if e.kind() == std::io::ErrorKind::InvalidData => {
                        Reply::error(STATUS_INVALID)
                    }

                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        Reply::error(STATUS_OVERFLOW)
                    }

                    Err(_) => Reply::error(STATUS_IO),
                }
            }

            Ok(Some(ControlOperation::Sync)) => {
                let Ok(mut state) = self.sync.lock() else {
                    return Reply::error(STATUS_IO);
                };

                let now = std::time::Instant::now();

                let mut result = state.exchange(
                    peer, &request.payload, now,
                );

                let reported = result.as_ref().ok()
                    .and_then(|_| {
                        crate::control_sync::decode_report(&request.payload)
                    })
                    .filter(|r| {
                        state.plan_session(peer, &r.archive, r.root, now)
                            .is_some_and(|key| key.session == r.session)
                    });

                // Never hold both CONTROL and planner locks together.
                drop(state);

                // Capture an inventory reconciliation request without
                // holding the registry or planner lock.
                let reconcile_key = if let (
                    Some((store, _)),
                    Some(report),
                ) = (self.inventory.as_ref(), reported) {
                    let key =
                        crate::control_sync::SyncKey::from_request(peer, &report);

                    if let Ok(mut store) = store.try_lock() {
                        store.reconcile_due(&key, &report, now)
                            .then_some(key)
                    } else {
                        None
                    }
                } else {
                    None
                };

                let mut desired = None;

                let (target, mode_command) =
                    if let (Some(planner), Some(reported)) =
                    (self.planner.as_ref(), reported)
                {
                    if let Ok(mut engine) = planner.try_lock() {
                        let target = engine.ssd_sync(&reported, now);

                        let idle = result.as_ref().is_ok_and(|reply| {
                            reply.command == crate::control_wire::CMD_NONE
                        });

                        let mode_command = engine.runtime_mode_sync(
                            &reported,
                            now,
                            idle && target.is_none(),
                        );

                        if let Some(key) = reconcile_key.as_ref() {
                            desired = engine.ssd_desired_evidence(
                                &key.session, now,
                            );
                        }

                        (target, mode_command)
                    } else {
                        (None, None)
                    }
                } else {
                    (None, None)
                };

                // All planner locks have been released. Only the isolated
                // CONTROL inventory store performs the bounded disk work.
                //
                // Existing desired maps can be compared even with learning
                // off or without a currently loaded history.
                if let (
                    Some((store, snapshot)),
                    Some(key),
                    Some(report),
                ) = (
                    self.inventory.as_ref(),
                    reconcile_key.as_ref(),
                    reported,
                ) {
                    if let Ok(mut store) = store.try_lock() {
                        let catalogue = snapshot();

                        // A storage error is recorded in management status.
                        // It must not invalidate an ordinary heartbeat.
                        let _ = store.reconcile(
                            &catalogue,
                            key,
                            &report,
                            desired.as_ref(),
                        );
                    }
                }

                // The planner lock has been released before re-locking
                // the registry. Never replace an already pending command.
                if result.as_ref().is_ok_and(|reply| {
                    reply.command == crate::control_wire::CMD_NONE
                }) {
                    if let Ok(mut registry) = self.sync.try_lock() {
                        let now = std::time::Instant::now();

                        let issued = if let Some(target) = target {
                            registry.issue_capacity_for_report(
                                peer,
                                &request.payload,
                                target,
                                now,
                            )
                        } else if let Some(command) = mode_command {
                            registry.issue_mode_for_report(
                                peer,
                                &request.payload,
                                command,
                                now,
                            )
                        } else {
                            None
                        };

                        if let Some(reply) = issued {
                            result = Ok(reply);
                        }
                    }
                }

                match result {
                    Ok(reply) => match reply.encode() {
                        Some(body) => Reply::ok(0, body.to_vec()),
                        None => Reply::error(STATUS_IO),
                    },
                    Err(crate::control_sync::SyncError::Invalid) => {
                        Reply::error(STATUS_INVALID)
                    }
                    Err(crate::control_sync::SyncError::Capacity) => {
                        Reply::error(STATUS_OVERFLOW)
                    }
                }
            }

            // DATA operations are never executed here.
            Ok(None) => Reply::error(STATUS_INVALID),

            Err(status) => Reply::error(status),
        }
    }
}

#[cfg(test)]
mod dispatcher_tests {
    use super::*;
    use crate::protocol::*;
    use crate::telemetry_queue::channel;
    use std::sync::mpsc::TryRecvError;

    fn request(op: u32, payload: Vec<u8>) -> Request {
        Request {
            op,
            id: 42,
            offset: 0,
            length: 0,
            payload,
        }
    }

    #[test]
    fn telemetry_payload_is_preserved() {
        let (tx, rx) = channel(4);
        let dispatcher = ControlDispatcher::new(tx);

        let payload = vec![0, 1, 2, 255];

        let reply = dispatcher.execute(request(OP_TELEMETRY, payload.clone()));

        assert_eq!(reply.status, STATUS_OK);
        assert_eq!(reply.value, 0);
        assert!(reply.body.is_empty());

        assert_eq!(rx.try_receive().unwrap(), payload);
    }

    #[test]
    fn full_queue_returns_overflow() {
        let (tx, rx) = channel(1);
        let dispatcher = ControlDispatcher::new(tx);

        assert_eq!(
            dispatcher.execute(request(OP_TELEMETRY, vec![1])).status,
            STATUS_OK
        );

        assert_eq!(
            dispatcher.execute(request(OP_TELEMETRY, vec![2])).status,
            STATUS_OVERFLOW
        );

        assert_eq!(rx.try_receive().unwrap(), vec![1]);

        assert_eq!(
            dispatcher.execute(request(OP_TELEMETRY, vec![3])).status,
            STATUS_OK
        );
    }

    #[test]
    fn closed_queue_returns_io() {
        let (tx, rx) = channel(1);
        let dispatcher = ControlDispatcher::new(tx);

        drop(rx);

        assert_eq!(
            dispatcher.execute(request(OP_TELEMETRY, vec![1])).status,
            STATUS_IO
        );
    }

    #[test]
    fn malformed_telemetry_never_enters_queue() {
        let (tx, rx) = channel(4);
        let dispatcher = ControlDispatcher::new(tx);

        let empty = request(OP_TELEMETRY, Vec::new());

        let oversized = request(OP_TELEMETRY, vec![0; MAX_EVENT_BYTES + 1]);

        let mut bad_offset = request(OP_TELEMETRY, vec![1]);

        bad_offset.offset = 1;

        let mut bad_length = request(OP_TELEMETRY, vec![1]);

        bad_length.length = 1;

        for r in [empty, oversized, bad_offset, bad_length] {
            assert_eq!(dispatcher.execute(r).status, STATUS_INVALID);
        }

        assert_eq!(rx.try_receive(), Err(TryRecvError::Empty));
    }

    #[test]
    fn maximum_payload_is_accepted() {
        let (tx, rx) = channel(1);
        let dispatcher = ControlDispatcher::new(tx);

        let payload = vec![7; MAX_EVENT_BYTES];

        assert_eq!(
            dispatcher
                .execute(request(OP_TELEMETRY, payload.clone()))
                .status,
            STATUS_OK
        );

        assert_eq!(rx.try_receive().unwrap(), payload);
    }

    #[test]
    fn data_operations_are_rejected() {
        let (tx, rx) = channel(4);
        let dispatcher = ControlDispatcher::new(tx);

        for op in OP_CATALOG..=OP_PACKAGE_READ {
            let r = match op {
                OP_CATALOG | OP_STATS | OP_PACKAGES => request(op, Vec::new()),

                OP_PACKAGE_READ => {
                    let mut r = request(op, vec![b'a'; 64]);
                    r.length = 1;
                    r
                }

                _ => request(op, b"fixture.pak".to_vec()),
            };

            assert_eq!(dispatcher.execute(r).status, STATUS_INVALID);
        }

        assert_eq!(rx.try_receive(), Err(TryRecvError::Empty));
    }

    #[test]
    fn ssd_plan_is_not_advertised_ready() {
        let (tx, rx) = channel(4);
        let dispatcher = ControlDispatcher::new(tx);

        assert_eq!(
            dispatcher.execute(request(OP_SSD_PLAN, vec![1])).status,
            STATUS_INVALID
        );

        assert_eq!(rx.try_receive(), Err(TryRecvError::Empty));
    }

    #[test]
    fn acknowledgement_is_header_only() {
        let (tx, _rx) = channel(4);
        let dispatcher = ControlDispatcher::new(tx);

        let reply = dispatcher.execute(request(OP_TELEMETRY, vec![1]));

        let mut wire = Vec::new();

        reply.write(&mut wire, 42).unwrap();

        assert_eq!(wire.len(), RESPONSE_SIZE);
        assert_eq!(&wire[..4], MAGIC);

        assert_eq!(
            u32::from_be_bytes(wire[4..8].try_into().unwrap()),
            STATUS_OK
        );

        assert_eq!(u32::from_be_bytes(wire[8..12].try_into().unwrap()), 42);

        assert_eq!(&wire[12..24], &[0u8; 12]);
    }
}

#[cfg(test)]
mod ssd_live_tests {
    use super::*;
    use crate::config::TelemetryMode;
    use crate::control_wire::{SyncRequest, CMD_NONE, MAX_BODY};
    use crate::live_telemetry::LiveTelemetry;
    use crate::protocol::*;
    use crate::telemetry_queue::channel;
    use std::sync::{Arc, Mutex};

    fn request(op: u32, payload: Vec<u8>) -> Request {
        Request {
            op,
            id: 1,
            offset: 0,
            length: 0,
            payload,
        }
    }

    fn mtl3(tick: u64, waited: u64) -> Vec<u8> {
        let mut b = b"MTL3".to_vec();

        b.extend_from_slice(&[7; 16]);
        b.extend_from_slice(&11u64.to_be_bytes());
        b.extend_from_slice(&0u64.to_be_bytes());

        b.extend_from_slice(&7u16.to_be_bytes());
        b.extend_from_slice(&1u16.to_be_bytes());
        b.extend_from_slice(b"fixture");

        b.push(1);
        b.extend_from_slice(&1u16.to_be_bytes());
        b.push(8);
        b.extend_from_slice(b"data.pak");

        let end = tick * 1_000_000 - 100;

        b.extend_from_slice(&end.to_be_bytes());
        b.extend_from_slice(&0u64.to_be_bytes());
        b.extend_from_slice(&262144u32.to_be_bytes());
        b.extend_from_slice(&400u32.to_be_bytes());
        b.extend_from_slice(&1u16.to_be_bytes());

        b.push(2);
        b.push(1);

        b.extend_from_slice(&tick.to_be_bytes());
        b.extend_from_slice(&(end - 500).to_be_bytes());
        b.extend_from_slice(&(end - 400).to_be_bytes());
        b.extend_from_slice(&1u16.to_be_bytes());
        b.extend_from_slice(&1u16.to_be_bytes());

        b.push(2);

        for word in [
            tick * 1_000_000,
            2,
            waited,
            u64::from(waited != 0),
            0,
            0,
            0,
        ] {
            b.extend_from_slice(&word.to_be_bytes());
        }

        b
    }

    #[test]
    fn base_meter_bypasses_full_learning_queue_and_requires_report_owner() {
        use crate::control_wire::{IoRow, IoSnapshot, UNKNOWN_U32, UNKNOWN_U64};
        let engine = Arc::new(Mutex::new(LiveTelemetry::new(TelemetryMode::Off)));
        let (tx, rx) = channel(1);
        let dispatcher = ControlDispatcher::new(tx).with_ssd_planner(Arc::clone(&engine));
        let status = SyncRequest {
            archive: [7; 16], session: 11, sequence: 1, ack_id: 0,
            ack_state: 0, active_mode: 1, usb_state: 0, learning_mode: 0,
            used_blocks: UNKNOWN_U32, min_mib: 0, target_mib: 0, max_mib: 0,
            free_bytes: UNKNOWN_U64, build_done: 0, build_total: 0, root: b"fixture",
        };
        let mut body = [0; MAX_BODY];
        let n = status.encode(&mut body).unwrap();
        assert_eq!(dispatcher.execute(request(OP_CONTROL_SYNC, body[..n].to_vec())).status, STATUS_OK);
        assert_eq!(dispatcher.execute(request(OP_TELEMETRY, vec![1])).status, STATUS_OK);
        let snapshot = IoSnapshot {
            archive: [7; 16], session: 11, sample_us: 1_000_000,
            span_us: 1_000_000, active_mode: 1, usb_state: 0,
            measured: 7, ssd_gate: crate::control_wire::SSD_GATE_WORKER_NOT_READY, rows: [IoRow::default(); 3],
        }.encode().unwrap().to_vec();
        let other = "127.0.0.2".parse().unwrap();
        assert_eq!(dispatcher.execute_from(request(OP_TELEMETRY, snapshot.clone()), other).status, STATUS_INVALID);
        assert_eq!(dispatcher.execute(request(OP_TELEMETRY, snapshot)).status, STATUS_OK);
        assert_eq!(engine.lock().unwrap().io_summary()["span_us"], 1_000_000);
        let query = || request(OP_ENGINE_SETTINGS, b"GET_IO\0fixture".to_vec());
        let parse = |r: Reply| {
            assert_eq!(r.status, STATUS_OK);
            serde_json::from_slice::<serde_json::Value>(&r.body).unwrap()
        };
        let got = parse(dispatcher.execute(query()));
        let expected = engine.lock().unwrap().io_summary();
        for field in ["available","session","sample_us","span_us","lan","usb","ssd"] {
            assert_eq!(got[field], expected[field]);
        }
        assert_eq!(parse(dispatcher.execute_from(query(), other))["available"], false);
        assert_eq!(parse(dispatcher.execute(request(OP_ENGINE_SETTINGS,b"GET_IO\0wrong".to_vec())))["available"], false);
        assert_eq!(dispatcher.execute(request(OP_ENGINE_SETTINGS,b"GET_IO\0".to_vec())).status, STATUS_INVALID);
        assert_eq!(rx.try_receive().unwrap(), vec![1]);
    }

    #[test]
    fn auto_mode_command_roundtrip_and_terminal_ack() {
        use crate::control_wire::{
            decode_reply, ClientCursor, ACK_DONE, CMD_DUAL,
            UNKNOWN_U32, UNKNOWN_U64,
        };

        // Turning server learning off returns a previously parked
        // USB reader to the ordinary Dual reader assignment.
        let engine = Arc::new(Mutex::new(
            LiveTelemetry::new(TelemetryMode::Off)
        ));

        let (tx, _rx) = channel(4);

        let dispatcher = ControlDispatcher::new(tx)
            .with_ssd_planner(engine);

        let mut cursor = ClientCursor::default();

        let mut status = SyncRequest {
            archive: [7; 16],
            session: 11,
            sequence: cursor.advance().unwrap(),
            ack_id: 0,
            ack_state: 0,
            active_mode: 1,
            usb_state: 3,
            learning_mode: 1,
            used_blocks: UNKNOWN_U32,
            min_mib: 0,
            target_mib: 0,
            max_mib: 0,
            free_bytes: UNKNOWN_U64,
            build_done: 0,
            build_total: 0,
            root: b"fixture",
        };

        let mut body = [0; MAX_BODY];

        let n = status.encode(&mut body).unwrap();
        let original = body[..n].to_vec();

        let reply = dispatcher.execute(
            request(OP_CONTROL_SYNC, original.clone())
        );

        assert_eq!(reply.status, STATUS_OK);

        let command = decode_reply(&reply.body).unwrap();

        assert_eq!(command.command, CMD_DUAL);
        assert_eq!(command.argument, 0);

        assert!(cursor.observe_with(11, &command, |op, arg| {
            assert_eq!(op, CMD_DUAL);
            assert_eq!(arg, 0);
            ACK_DONE
        }));

        let repeated = dispatcher.execute(
            request(OP_CONTROL_SYNC, original)
        );

        let retry = decode_reply(&repeated.body).unwrap();

        assert_eq!(retry.command_id, command.command_id);

        assert!(cursor.observe_with(11, &retry, |_, _| {
            panic!("mode command executed twice")
        }));

        status.sequence = cursor.advance().unwrap();
        (status.ack_id, status.ack_state) = cursor.ack();

        status.active_mode = 2;
        status.usb_state = 2;

        let n = status.encode(&mut body).unwrap();

        let done = dispatcher.execute(
            request(OP_CONTROL_SYNC, body[..n].to_vec())
        );

        assert_eq!(done.status, STATUS_OK);
        assert_eq!(
            decode_reply(&done.body).unwrap().command,
            CMD_NONE
        );
    }

    #[test]
    fn ssd_capacity_command_roundtrip_and_terminal_ack() {
        use crate::control_wire::{
            decode_reply, ClientCursor, ACK_DONE, CMD_SSD_CAPACITY,
        };

        let engine = Arc::new(Mutex::new(
            LiveTelemetry::new(TelemetryMode::Learn)
        ));

        {
            let mut s = engine.lock().unwrap();
            s.process(&mtl3(1, 0)).unwrap();
            s.process(&mtl3(2, 20_000)).unwrap();
        }

        let (tx, _rx) = channel(4);

        let dispatcher = ControlDispatcher::new(tx)
            .with_ssd_planner(Arc::clone(&engine));

        let mut cursor = ClientCursor::default();

        let mut status = SyncRequest {
            archive: [7; 16],
            session: 11,
            sequence: cursor.advance().unwrap(),
            ack_id: 0,
            ack_state: 0,
            active_mode: 2,
            usb_state: 2,
            learning_mode: 1,
            used_blocks: 0,
            min_mib: 64,
            target_mib: 1024,
            max_mib: 2048,
            free_bytes: 384 * 1024 * 1024,
            build_done: 0,
            build_total: 0,
            root: b"fixture",
        };

        let mut body = [0; MAX_BODY];

        let n = status.encode(&mut body).unwrap();
        let first = body[..n].to_vec();

        let reply = dispatcher.execute(
            request(OP_CONTROL_SYNC, first.clone())
        );

        assert_eq!(reply.status, STATUS_OK);

        let command = decode_reply(&reply.body).unwrap();

        assert_eq!(command.command, CMD_SSD_CAPACITY);
        assert_eq!(command.argument, 128);

        assert!(cursor.observe_with(11, &command, |op, arg| {
            assert_eq!(op, CMD_SSD_CAPACITY);
            assert_eq!(arg, 128);
            ACK_DONE
        }));

        let retry = dispatcher.execute(
            request(OP_CONTROL_SYNC, first.clone())
        );

        let repeated = decode_reply(&retry.body).unwrap();

        assert_eq!(repeated.command_id, command.command_id);

        assert!(cursor.observe_with(11, &repeated, |_, _| {
            panic!("duplicate capacity command executed")
        }));

        status.sequence = cursor.advance().unwrap();
        (status.ack_id, status.ack_state) = cursor.ack();
        status.target_mib = 128;

        let n = status.encode(&mut body).unwrap();

        let reply = dispatcher.execute(
            request(OP_CONTROL_SYNC, body[..n].to_vec())
        );

        assert_eq!(reply.status, STATUS_OK);
        assert_eq!(decode_reply(&reply.body).unwrap().command, CMD_NONE);

        let stale = dispatcher.execute(
            request(OP_CONTROL_SYNC, first)
        );

        assert_eq!(stale.status, STATUS_INVALID);

        let summary = engine.lock().unwrap().learning_summary();

        assert_eq!(summary["ssd_planner"]["current_mib"], 128);
        assert_eq!(
            summary["ssd_planner"]["capacity_commands_enabled"],
            true
        );
        assert_eq!(summary["ssd_planner"]["execution_enabled"], false);
    }

    #[test]
    fn ssd_live_wire_plan_is_peer_scoped_and_read_only() {
        let engine = Arc::new(Mutex::new(
            LiveTelemetry::new(TelemetryMode::Learn)
        ));

        {
            let mut s = engine.lock().unwrap();
            s.process(&mtl3(1, 0)).unwrap();
            s.process(&mtl3(2, 20_000)).unwrap();
        }

        let (tx, _rx) = channel(4);

        let dispatcher = ControlDispatcher::new(tx)
            .with_ssd_planner(Arc::clone(&engine));

        let mut query = b"SSD1".to_vec();

        query.extend_from_slice(&[7; 16]);
        query.push(0);
        query.extend_from_slice(&0u32.to_be_bytes());
        query.extend_from_slice(&0u32.to_be_bytes());
        query.extend_from_slice(&7u16.to_be_bytes());
        query.extend_from_slice(b"fixture");

        assert_eq!(
            dispatcher.execute(
                request(OP_SSD_PLAN, query.clone())
            ).status,
            STATUS_INVALID
        );

        let status = SyncRequest {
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
            target_mib: 8,
            max_mib: 64,
            free_bytes: 2 * 1024 * 1024 * 1024,
            build_done: 0,
            build_total: 0,
            root: b"fixture",
        };

        let mut body = [0; MAX_BODY];
        let n = status.encode(&mut body).unwrap();

        let reply = dispatcher.execute(
            request(OP_CONTROL_SYNC, body[..n].to_vec())
        );

        assert_eq!(reply.status, STATUS_OK);

        assert_eq!(
            crate::control_wire::decode_reply(&reply.body)
                .unwrap().command,
            CMD_NONE
        );

        let reply = dispatcher.execute(
            request(OP_SSD_PLAN, query.clone())
        );

        assert_eq!(reply.status, STATUS_OK);
        assert_eq!(reply.body.len(), 13);
        assert_eq!(&reply.body[1..9], b"data.pak");
        assert_eq!(&reply.body[9..13], &[0; 4]);

        let other = "127.0.0.2".parse().unwrap();

        assert_eq!(
            dispatcher.execute_from(
                request(OP_SSD_PLAN, query.clone()),
                other
            ).status,
            STATUS_INVALID
        );

        let summary = engine.lock().unwrap().learning_summary();

        assert_eq!(summary["ssd_planner"]["available"], true);
        assert_eq!(summary["ssd_planner"]["execution_enabled"], false);
        assert_eq!(
            summary["ssd_planner"]["decision"]["candidate_blocks"],
            1
        );

        query[20] = 1;

        assert_eq!(
            dispatcher.execute(request(OP_SSD_PLAN, query)).status,
            STATUS_INVALID
        );
    }
}
