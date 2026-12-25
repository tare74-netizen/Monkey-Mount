// SPDX-License-Identifier: GPL-3.0-or-later

use crate::client_registry::ClientRegistry;
use crate::config::Config;
use crate::data_dispatch::{DataDispatcher, Reply};
use crate::dispatch::{Operation, classify};
use crate::mirror_dispatch::{LearningMode, MirrorDispatcher};
use crate::prefetch::SequentialState;
use crate::prefetch_worker::PrefetchWorker;
use crate::protocol::*;
use crate::read_context::ReadContext;
use crate::reader::ReadEngine;
use crate::server_stats::ServerStats;
use crate::stats_dispatch;

use std::io;
use std::sync::{Arc, RwLock};

#[derive(Default)]
pub struct ConnectionContext {
    sequential: SequentialState,
}

impl ConnectionContext {
    pub fn new() -> Self {
        Self::default()
    }
}

pub struct ServerDispatcher {
    config: Config,
    statistics_config: RwLock<Config>,
    data: DataDispatcher,
    engine: Arc<ReadEngine>,
    stats: ServerStats,
    mirror: MirrorDispatcher,
    prefetch: PrefetchWorker,
    clients: Arc<ClientRegistry>,
}

impl ServerDispatcher {
    pub fn new(config: Config, engine: Arc<ReadEngine>) -> io::Result<Self> {
        let data = DataDispatcher::new(config.clone(), Arc::clone(&engine))?;

        let prefetch =
            PrefetchWorker::start(Arc::clone(&engine), config.prefetch_mib, config.adaptive)?;

        Ok(Self {
            statistics_config: RwLock::new(config.clone()),
            config,
            data,
            engine,
            stats: ServerStats::new(),
            mirror: MirrorDispatcher::new(),
            clients: ClientRegistry::new(),
            prefetch,
        })
    }

    pub fn clients(&self) -> &Arc<ClientRegistry> {
        &self.clients
    }

    pub fn config(&self) -> &Config {
        &self.config
    }

    // Only management and OP_STATS access this state.
    // DATA reads retain the existing configuration path.
    pub(crate) fn update_statistics_config(&self, config: &Config) {
        let mut current = self
            .statistics_config
            .write()
            .unwrap_or_else(|error| error.into_inner());

        current.cache_mib = config.cache_mib;
        current.prefetch_mib = config.prefetch_mib;
        current.adaptive = config.adaptive;
        current.memory_guard = config.memory_guard;
        current.reserve_mib = config.reserve_mib;
        current.connections = config.connections;
        current.control_connections = config.control_connections;
    }

    fn statistics_config(&self) -> Config {
        self.statistics_config
            .read()
            .unwrap_or_else(|error| error.into_inner())
            .clone()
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

    pub fn prefetch(&self) -> &PrefetchWorker {
        &self.prefetch
    }

    fn read_request(&self, request: &Request, connection: &mut ConnectionContext) -> Reply {
        let snapshot = self.data.snapshot();

        let context = match ReadContext::resolve(&snapshot, request) {
            Ok(context) => context,
            Err(reply) => return reply,
        };

        let outcome = context.read(&self.engine, request);

        self.stats
            .record_read(outcome.elapsed_ns, outcome.reply.status == STATUS_OK);

        if outcome.reply.status == STATUS_OK {
            let row = context.row();

            self.stats.record_last_pak(&row.path, &row.suffix);
        }

        if outcome.reply.status == STATUS_OK && !outcome.reply.body.is_empty() {
            self.prefetch.observe(
                &mut connection.sequential,
                context.row(),
                request.offset,
                outcome.reply.body.len() as u64,
            );
        }

        if request.op == OP_MIRROR_READ {
            return self
                .mirror
                .finish(context.row(), request, outcome.reply, LearningMode::Off)
                .reply;
        }

        outcome.reply
    }

    fn record_request_error(&self, request: &Request, status: u32) {
        let detail = if matches!(request.op, OP_STAT | OP_READ | OP_MIRROR_READ) {
            let limit = request.payload.len().min(384);
            String::from_utf8_lossy(&request.payload[..limit]).into_owned()
        } else {
            String::new()
        };

        self.stats.record_event(&format!(
            "Request failed: op={} status={} {}",
            request.op, status, detail
        ));
    }

    pub fn execute(&self, request: &Request) -> Reply {
        self.execute_connection(request, &mut ConnectionContext::new())
    }

    pub fn execute_connection(
        &self,
        request: &Request,
        connection: &mut ConnectionContext,
    ) -> Reply {
        let operation = match classify(request) {
            Ok(operation) => operation,
            Err(status) => {
                self.stats.record_failure();
                self.record_request_error(request, status);
                return Reply::error(status);
            }
        };

        let reply = match operation {
            Operation::Catalogue | Operation::Stat => self.data.execute(request),

            Operation::Read | Operation::MirrorRead => Some(self.read_request(request, connection)),

            Operation::Stats => stats_dispatch::execute(
                request,
                &self.statistics_config(),
                &self.data,
                &self.engine,
                &self.stats,
                self.mirror.stats(),
                &self.clients,
                self.prefetch.stats(),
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
            self.record_request_error(request, reply.status);
        } else if request.op == OP_CATALOG {
            self.stats.record_event("Catalogue refreshed");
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
        assert_eq!(value["last_pak"], "");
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
    fn independent_connection_contexts() {
        let mut a = ConnectionContext::new();
        let mut b = ConnectionContext::new();

        assert_eq!(a.sequential.observe("revision", 0, 4096), 0);

        assert_eq!(a.sequential.observe("revision", 4096, 4096), 1);

        assert_eq!(b.sequential.observe("revision", 4096, 4096), 0);

        assert_eq!(a.sequential.observe("revision", 8192, 4096), 2);
    }

    #[test]
    fn connection_dispatch_keeps_existing_operations() {
        let s = server();
        let mut connection = ConnectionContext::new();

        let r = s.execute_connection(&request(OP_CATALOG, vec![], 0), &mut connection);

        assert_eq!(r.status, STATUS_OK);

        let r = s.execute_connection(
            &request(OP_READ, b"missing.pak".to_vec(), 4096),
            &mut connection,
        );

        assert_eq!(r.status, STATUS_NOT_FOUND);
        assert_eq!(s.prefetch().stats().jobs, 0);
    }

    #[test]
    fn request_errors_are_logged_once() {
        let s = server();

        let r = s.execute(&request(OP_READ, b"missing.pak".to_vec(), 1));

        assert_eq!(r.status, STATUS_NOT_FOUND);

        let events = s.stats().event_log();

        assert_eq!(events.len(), 1);
        assert!(events[0].contains("Request failed:"));
        assert!(events[0].contains("missing.pak"));
        assert!(events[0].contains(&format!("status={}", STATUS_NOT_FOUND)));

        let r = s.execute(&request(u32::MAX, vec![], 0));

        assert_eq!(r.status, STATUS_INVALID);
        assert_eq!(s.stats().event_log().len(), 2);

        let snapshot = s.stats().snapshot(
            s.engine().stats(),
            s.engine().cache().stats(),
            s.engine().shared_stats(),
        );

        assert_eq!(snapshot["failures"], 2);
    }

    #[test]
    fn catalogue_refresh_is_logged() {
        let s = server();

        let r = s.execute(&request(OP_CATALOG, vec![], 0));

        assert_eq!(r.status, STATUS_OK);

        let events = s.stats().event_log();

        assert_eq!(events.len(), 1);
        assert!(events[0].ends_with("Catalogue refreshed"));
    }

    #[test]
    fn successful_stats_and_packages_do_not_log() {
        let s = server();

        for op in [OP_STATS, OP_PACKAGES] {
            let r = s.execute(&request(op, vec![], 0));
            assert_eq!(r.status, STATUS_OK);
        }

        assert!(s.stats().event_log().is_empty());
    }

    #[test]
    fn request_error_does_not_log_control_payload() {
        let s = server();

        let r = s.execute(&request(
            OP_TELEMETRY,
            b"private-control-payload".to_vec(),
            0,
        ));

        assert_eq!(r.status, STATUS_INVALID);

        let events = s.stats().event_log();

        assert_eq!(events.len(), 1);
        assert!(!events[0].contains("private-control-payload"));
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

#[cfg(test)]
mod live_statistics_tests {
    use super::*;
    use crate::cache::RamCache;
    use serde_json::{Value, json};

    fn fixture() -> ServerDispatcher {
        let config = Config {
            cache_mib: 32,
            prefetch_mib: 0,
            memory_guard: false,
            ..Config::default()
        };

        let cache = Arc::new(RamCache::new(config.cache_bytes()));

        let engine = Arc::new(ReadEngine::new(cache));

        ServerDispatcher::new(config, engine).unwrap()
    }

    fn stats(d: &ServerDispatcher) -> Value {
        let reply = d.execute(&Request {
            op: OP_STATS,
            id: 42,
            offset: 0,
            length: 0,
            payload: Vec::new(),
        });

        assert_eq!(reply.status, STATUS_OK);

        serde_json::from_slice(&reply.body).unwrap()
    }

    #[test]
    fn statistics_reflect_live_configuration() {
        let d = fixture();

        let mut config = d.config().clone();

        config.cache_mib = 64;
        config.prefetch_mib = 4;
        config.memory_guard = true;
        config.reserve_mib = 1024;

        d.update_statistics_config(&config);

        let state = stats(&d);

        assert_eq!(state["configured_cache_bytes"], json!(64u64 * 1048576));

        assert_eq!(state["prefetch_bytes"], json!(4u64 * 1048576));

        assert_eq!(state["memory_guard"], json!(true));

        assert_eq!(state["memory_reserve_bytes"], json!(1024u64 * 1048576));
    }

    #[test]
    fn actual_cache_budget_remains_independent() {
        let d = fixture();

        let mut config = d.config().clone();
        config.cache_mib = 128;

        d.update_statistics_config(&config);

        let state = stats(&d);

        assert_eq!(state["configured_cache_bytes"], json!(128u64 * 1048576));

        assert_eq!(state["budget_bytes"], json!(32u64 * 1048576));
    }

    #[test]
    fn prefetch_budget_respects_actual_cache_limit() {
        let d = fixture();

        let mut config = d.config().clone();

        config.prefetch_mib = 64;

        d.update_statistics_config(&config);

        assert_eq!(stats(&d)["prefetch_bytes"], json!(8u64 * 1048576));
    }

    #[test]
    fn statistics_update_preserves_startup_configuration() {
        let d = fixture();

        let original = d.config().clone();

        let mut config = original.clone();

        config.cache_mib = 128;
        config.connections = 8;
        config.port = 18776;

        d.update_statistics_config(&config);

        assert_eq!(d.config(), &original);

        assert_eq!(d.statistics_config().port, original.port);

        assert_eq!(d.statistics_config().cache_mib, 128);
    }

    #[test]
    fn statistics_update_preserves_measurement_counters() {
        let d = fixture();

        d.stats().record_sent(262144);

        let mut config = d.config().clone();
        config.cache_mib = 64;

        d.update_statistics_config(&config);

        assert_eq!(stats(&d)["network_bytes"], json!(262144));
    }
}
