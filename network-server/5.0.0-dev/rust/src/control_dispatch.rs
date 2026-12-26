// SPDX-License-Identifier: GPL-3.0-or-later

use crate::dispatch::{Operation, classify};
use crate::protocol::Request;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ControlOperation {
    Telemetry,
    SsdPlan,
    Sync,
}

pub fn classify_control(request: &Request) -> Result<Option<ControlOperation>, u32> {
    if request.op == crate::protocol::OP_CONTROL_SYNC {
        return if request.offset == 0
            && request.length == 0
            && crate::control_wire::decode_request(&request.payload).is_some()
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
    telemetry: TelemetrySender,
    sync: std::sync::Arc<std::sync::Mutex<crate::control_sync::SyncRegistry>>,
}

impl ControlDispatcher {
    pub fn new(telemetry: TelemetrySender) -> Self {
        Self {
            telemetry,
            sync: Default::default(),
        }
    }

    pub fn sync_registry(
        &self,
    ) -> std::sync::Arc<std::sync::Mutex<crate::control_sync::SyncRegistry>> {
        std::sync::Arc::clone(&self.sync)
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
        match classify_control(&request) {
            Ok(Some(ControlOperation::Telemetry)) => {
                if request.payload.len() > MAX_EVENT_BYTES {
                    return Reply::error(STATUS_INVALID);
                }

                match self.telemetry.submit(request.payload) {
                    SubmitResult::Accepted => Reply::ok(0, Vec::new()),

                    SubmitResult::Full => Reply::error(STATUS_OVERFLOW),

                    SubmitResult::Invalid => Reply::error(STATUS_INVALID),

                    SubmitResult::Closed => Reply::error(STATUS_IO),
                }
            }

            // OP10 is reserved for the SSD Assist worker.
            Ok(Some(ControlOperation::SsdPlan)) => Reply::error(STATUS_INVALID),

            Ok(Some(ControlOperation::Sync)) => {
                let Ok(mut state) = self.sync.lock() else {
                    return Reply::error(STATUS_IO);
                };

                match state.exchange(
                    peer,
                    &request.payload,
                    std::time::Instant::now(),
                ) {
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
