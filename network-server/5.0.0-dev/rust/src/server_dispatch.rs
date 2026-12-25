// SPDX-License-Identifier: GPL-3.0-or-later

use crate::config::Config;
use crate::data_dispatch::{DataDispatcher, Reply};
use crate::dispatch::{Operation, classify};
use crate::mirror_dispatch::{LearningMode, MirrorDispatcher};
use crate::protocol::*;
use crate::read_context::ReadContext;
use crate::reader::ReadEngine;
use crate::server_stats::ServerStats;
use crate::stats_dispatch;

use std::io;
use std::sync::Arc;

pub struct ServerDispatcher {
    config: Config,
    data: DataDispatcher,
    engine: Arc<ReadEngine>,
    stats: ServerStats,
    mirror: MirrorDispatcher,
}

impl ServerDispatcher {
    pub fn new(config: Config, engine: Arc<ReadEngine>) -> io::Result<Self> {
        let data = DataDispatcher::new(config.clone(), Arc::clone(&engine))?;

        Ok(Self {
            config,
            data,
            engine,
            stats: ServerStats::new(),
            mirror: MirrorDispatcher::new(),
        })
    }

    pub fn config(&self) -> &Config {
        &self.config
    }

    pub fn data(&self) -> &DataDispatcher {
        &self.data
    }

    pub fn engine(&self) -> &Arc<ReadEngine> {
        &self.engine
    }

    pub fn stats(&self) -> &ServerStats {
        &self.stats
    }

    pub fn mirror(&self) -> &MirrorDispatcher {
        &self.mirror
    }

    fn read_request(&self, request: &Request) -> Reply {
        let context = match ReadContext::resolve(&self.data, request) {
            Ok(context) => context,
            Err(reply) => return reply,
        };

        let outcome = context.read(&self.engine, request);

        self.stats
            .record_read(outcome.elapsed_ns, outcome.reply.status == STATUS_OK);

        if request.op == OP_MIRROR_READ {
            return self
                .mirror
                .finish(context.row(), request, outcome.reply, LearningMode::Off)
                .reply;
        }

        outcome.reply
    }

    pub fn execute(&self, request: &Request) -> Reply {
        let operation = match classify(request) {
            Ok(operation) => operation,
            Err(status) => {
                self.stats.record_failure();
                return Reply::error(status);
            }
        };

        let reply = match operation {
            Operation::Catalogue | Operation::Stat => self.data.execute(request),

            Operation::Read | Operation::MirrorRead => Some(self.read_request(request)),

            Operation::Stats => stats_dispatch::execute(
                request,
                &self.config,
                &self.data,
                &self.engine,
                &self.stats,
            ),

            Operation::Packages | Operation::PackageRead => {
                let snapshot = self.data.snapshot();

                snapshot.package_dispatcher().execute(request)
            }

            // Learning and control workers are not
            // connected yet. Never advertise readiness.
            Operation::MirrorPlan | Operation::Telemetry | Operation::SsdPlan => {
                Some(Reply::error(STATUS_INVALID))
            }
        };

        let reply = reply.unwrap_or_else(|| Reply::error(STATUS_INVALID));

        if reply.status != STATUS_OK {
            self.stats.record_failure();
        }

        reply
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cache::RamCache;

    fn server() -> ServerDispatcher {
        let config = Config::default();

        let cache = Arc::new(RamCache::new(config.cache_bytes()));

        let engine = Arc::new(ReadEngine::new(cache));

        ServerDispatcher::new(config, engine).unwrap()
    }

    fn request(op: u32, payload: Vec<u8>, length: u32) -> Request {
        Request {
            op,
            id: 42,
            offset: 0,
            length,
            payload,
        }
    }

    #[test]
    fn catalogue_dispatch() {
        let s = server();

        let r = s.execute(&request(OP_CATALOG, vec![], 0));

        assert_eq!(r.status, STATUS_OK);

        let value: serde_json::Value = serde_json::from_slice(&r.body).unwrap();

        assert_eq!(value, serde_json::json!([]));
    }

    #[test]
    fn missing_file_dispatch() {
        let s = server();

        for op in [OP_STAT, OP_READ, OP_MIRROR_READ] {
            let r = s.execute(&request(
                op,
                b"missing.pak".to_vec(),
                if op == OP_STAT { 0 } else { 1 },
            ));

            assert_eq!(r.status, STATUS_NOT_FOUND);
        }
    }

    #[test]
    fn stats_dispatch() {
        let s = server();

        let r = s.execute(&request(OP_STATS, vec![], 0));

        assert_eq!(r.status, STATUS_OK);

        let value: serde_json::Value = serde_json::from_slice(&r.body).unwrap();

        assert_eq!(value["games"], 0);
        assert_eq!(value["files"], 0);
        assert_eq!(value["learning"]["mode"], "off");
    }

    #[test]
    fn package_catalogue_dispatch() {
        let s = server();

        let r = s.execute(&request(OP_PACKAGES, vec![], 0));

        assert_eq!(r.status, STATUS_OK);

        let value: serde_json::Value = serde_json::from_slice(&r.body).unwrap();

        assert_eq!(value["items"], serde_json::json!([]));
    }

    #[test]
    fn unknown_package_token_rejected() {
        let s = server();

        let r = s.execute(&request(OP_PACKAGE_READ, vec![b'a'; 64], 1));

        assert_eq!(r.status, STATUS_INVALID);
    }

    #[test]
    fn unavailable_workers_rejected() {
        let s = server();

        for op in [OP_MIRROR_PLAN, OP_TELEMETRY, OP_SSD_PLAN] {
            let r = s.execute(&request(op, b"fixture".to_vec(), 0));

            assert_eq!(r.status, STATUS_INVALID);
        }
    }

    #[test]
    fn invalid_operation_rejected() {
        let s = server();

        let r = s.execute(&request(u32::MAX, vec![], 0));

        assert_eq!(r.status, STATUS_INVALID);
    }

    #[test]
    fn failed_requests_counted_once() {
        let s = server();

        for op in [OP_READ, OP_MIRROR_READ] {
            let r = s.execute(&request(op, b"missing.pak".to_vec(), 1));

            assert_eq!(r.status, STATUS_NOT_FOUND);
        }

        let r = s.execute(&request(u32::MAX, vec![], 0));

        assert_eq!(r.status, STATUS_INVALID);

        let snapshot = s.stats().snapshot(
            s.engine().stats(),
            s.engine().cache().stats(),
            s.engine().shared_stats(),
        );

        assert_eq!(snapshot["failures"], 3);
        assert_eq!(snapshot["successful_reads"], 0);
        assert_eq!(snapshot["network_bytes"], 0);
    }

    #[test]
    fn response_keeps_bnp2_header() {
        let s = server();

        let r = s.execute(&request(OP_CATALOG, vec![], 0));

        let mut wire = Vec::new();

        r.write(&mut wire, 42).unwrap();

        assert_eq!(&wire[..4], b"BNP2");

        assert_eq!(u32::from_be_bytes(wire[8..12].try_into().unwrap()), 42);

        assert_eq!(wire.len(), RESPONSE_SIZE + r.body.len());
    }
}
