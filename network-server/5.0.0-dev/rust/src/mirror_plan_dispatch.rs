// SPDX-License-Identifier: GPL-3.0-or-later

use crate::catalogue::{Row, open_row};
use crate::config::valid_rel;
use crate::data_dispatch::{DataDispatcher, Reply};
use crate::dispatch::{Operation, classify};
use crate::mirror_dispatch::LearningMode;
use crate::mirror_plan::{PlanRange, is_archive_index};
use crate::protocol::*;

use std::sync::mpsc::{self, SyncSender, TrySendError};
use std::time::Duration;

pub const PLAN_TIMEOUT: Duration = Duration::from_millis(500);

pub struct PlanQuery {
    pub index: Row,
    pub reply: SyncSender<Vec<PlanRange>>,
}

pub struct MirrorPlanDispatcher {
    queue: SyncSender<PlanQuery>,
}

impl MirrorPlanDispatcher {
    pub fn new(queue: SyncSender<PlanQuery>) -> Self {
        Self { queue }
    }

    fn empty() -> Reply {
        Reply::ok(0, b"[]".to_vec())
    }

    fn query(&self, index: Row) -> Reply {
        let (tx, rx) = mpsc::sync_channel(1);

        match self.queue.try_send(PlanQuery { index, reply: tx }) {
            Ok(()) => {}

            Err(TrySendError::Full(_)) | Err(TrySendError::Disconnected(_)) => {
                return Self::empty();
            }
        }

        match rx.recv_timeout(PLAN_TIMEOUT) {
            Ok(mut ranges) => {
                ranges.truncate(MAX_MIRROR_PLAN);

                match serde_json::to_vec(&ranges) {
                    Ok(body) if body.len() <= MAX_PAYLOAD => Reply::ok(0, body),

                    Ok(_) => Reply::error(STATUS_OVERFLOW),

                    Err(_) => Reply::error(STATUS_IO),
                }
            }

            Err(_) => Self::empty(),
        }
    }

    pub fn execute(
        &self,
        request: &Request,
        dispatcher: &DataDispatcher,
        mode: LearningMode,
    ) -> Option<Reply> {
        if request.op != OP_MIRROR_PLAN {
            return None;
        }

        match classify(request) {
            Ok(Operation::MirrorPlan) => {}

            Err(status) => {
                return Some(Reply::error(status));
            }

            _ => {
                return Some(Reply::error(STATUS_INVALID));
            }
        }

        if mode != LearningMode::Active {
            return Some(Reply::error(STATUS_INVALID));
        }

        let path = match std::str::from_utf8(&request.payload) {
            Ok(path) if valid_rel(path) && is_archive_index(path) => path,

            _ => {
                return Some(Reply::error(STATUS_INVALID));
            }
        };

        let catalogue = dispatcher.snapshot();

        let Some(row) = catalogue.lookup(path) else {
            return Some(Reply::error(STATUS_INVALID));
        };

        // Verify current file identity.
        // No file payload is read.

        match open_row(row) {
            Ok(file) => drop(file),

            Err(error) => {
                return Some(Reply::from_io(error));
            }
        }

        let index = row.clone();

        drop(catalogue);

        Some(self.query(index))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cache::RamCache;
    use crate::config::Config;
    use crate::reader::ReadEngine;
    use std::sync::Arc;

    fn row() -> Row {
        Row {
            path: "Game/ampr_zstd.index".into(),
            revision: "r1".into(),
            suffix: ".index".into(),
            size: 4096,
            root: std::path::PathBuf::new(),
            rel: "Game/ampr_zstd.index".into(),
        }
    }

    fn request() -> Request {
        Request {
            op: OP_MIRROR_PLAN,
            id: 42,
            offset: 0,
            length: 0,
            payload: b"Game/ampr_zstd.index".to_vec(),
        }
    }

    fn dispatcher() -> DataDispatcher {
        let config = Config::default();

        let engine = Arc::new(ReadEngine::new(Arc::new(RamCache::new(
            config.cache_bytes(),
        ))));

        DataDispatcher::new(config, engine).unwrap()
    }

    #[test]
    fn legacy_timeout_value() {
        assert_eq!(PLAN_TIMEOUT.as_millis(), 500);
    }

    #[test]
    fn disconnected_learner_returns_empty() {
        let (tx, rx) = mpsc::sync_channel(1);

        drop(rx);

        let d = MirrorPlanDispatcher::new(tx);

        let r = d.query(row());

        assert_eq!(r.status, STATUS_OK);
        assert_eq!(r.body, b"[]");
    }

    #[test]
    fn busy_learner_returns_empty() {
        let (tx, _rx) = mpsc::sync_channel(1);
        let (reply, _result) = mpsc::sync_channel(1);

        tx.try_send(PlanQuery {
            index: row(),
            reply,
        })
        .ok()
        .unwrap();

        let d = MirrorPlanDispatcher::new(tx);

        let r = d.query(row());

        assert_eq!(r.status, STATUS_OK);
        assert_eq!(r.body, b"[]");
    }

    #[test]
    fn learner_response_wire_format() {
        let (tx, rx) = mpsc::sync_channel::<PlanQuery>(1);

        let worker = std::thread::spawn(move || {
            let q = rx.recv().unwrap();

            assert_eq!(q.index.path, "Game/ampr_zstd.index");

            q.reply
                .send(vec![PlanRange {
                    name: "data.pak".into(),
                    offset: 64,
                    length: 128,
                    hits: 3,
                }])
                .unwrap();
        });

        let d = MirrorPlanDispatcher::new(tx);

        let r = d.query(row());

        worker.join().unwrap();

        assert_eq!(r.status, STATUS_OK);
        assert_eq!(r.value, 0);

        let v: serde_json::Value = serde_json::from_slice(&r.body).unwrap();

        assert_eq!(v[0]["file"], "data.pak");
        assert_eq!(v[0]["offset"], 64);
        assert_eq!(v[0]["length"], 128);

        assert!(v[0].get("hits").is_none());
    }

    #[test]
    fn maximum_plan_length() {
        let (tx, rx) = mpsc::sync_channel::<PlanQuery>(1);

        let worker = std::thread::spawn(move || {
            let q = rx.recv().unwrap();

            let ranges = (0..100)
                .map(|i| PlanRange {
                    name: "data.pak".into(),
                    offset: i * 256,
                    length: 128,
                    hits: 3,
                })
                .collect();

            q.reply.send(ranges).unwrap();
        });

        let d = MirrorPlanDispatcher::new(tx);

        let r = d.query(row());

        worker.join().unwrap();

        let ranges: Vec<PlanRange> = serde_json::from_slice(&r.body).unwrap();

        assert_eq!(ranges.len(), MAX_MIRROR_PLAN);
    }

    #[test]
    fn inactive_modes_rejected() {
        let (tx, _rx) = mpsc::sync_channel(1);

        let d = MirrorPlanDispatcher::new(tx);
        let data = dispatcher();

        for mode in [LearningMode::Off, LearningMode::Learn] {
            let r = d.execute(&request(), &data, mode).unwrap();

            assert_eq!(r.status, STATUS_INVALID);
        }
    }

    #[test]
    fn missing_index_rejected() {
        let (tx, _rx) = mpsc::sync_channel(1);

        let d = MirrorPlanDispatcher::new(tx);
        let data = dispatcher();

        let r = d.execute(&request(), &data, LearningMode::Active).unwrap();

        assert_eq!(r.status, STATUS_INVALID);
    }

    #[test]
    fn invalid_offset_rejected() {
        let (tx, _rx) = mpsc::sync_channel(1);

        let d = MirrorPlanDispatcher::new(tx);
        let data = dispatcher();

        let mut req = request();
        req.offset = 1;

        let r = d.execute(&req, &data, LearningMode::Active).unwrap();

        assert_eq!(r.status, STATUS_INVALID);
    }

    #[test]
    fn timeout_returns_empty() {
        let (tx, rx) = mpsc::sync_channel::<PlanQuery>(1);

        let (release, wait) = mpsc::sync_channel::<()>(1);

        let worker = std::thread::spawn(move || {
            let query = rx.recv().unwrap();

            wait.recv().unwrap();

            drop(query);
        });

        let d = MirrorPlanDispatcher::new(tx);

        let r = d.query(row());

        release.send(()).unwrap();
        worker.join().unwrap();

        assert_eq!(r.status, STATUS_OK);
        assert_eq!(r.body, b"[]");
    }
}
