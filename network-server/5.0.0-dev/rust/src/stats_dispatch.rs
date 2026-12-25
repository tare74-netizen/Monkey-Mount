// SPDX-License-Identifier: GPL-3.0-or-later

use crate::cache::CacheStats;
use crate::client_registry::ClientRegistry;
use crate::config::Config;
use crate::data_dispatch::{DataDispatcher, Reply};
use crate::dispatch::{Operation, classify};
use crate::mirror_dispatch::MirrorStats;
use crate::platform::memory_info;
use crate::prefetch_worker::WorkerStats;
use crate::protocol::*;
use crate::reader::ReadEngine;
use crate::server_stats::ServerStats;

use serde_json::{Map, Value, json};

pub fn legacy_cache_fields(m: &mut Map<String, Value>, cache: &CacheStats) {
    m.insert("hits".into(), json!(cache.hits));
    m.insert("misses".into(), json!(cache.misses));
    m.insert("cache_bytes".into(), json!(cache.used));
    m.insert("budget_bytes".into(), json!(cache.budget));
    m.insert("evictions".into(), json!(cache.evictions));

    m.insert("prefetch_blocks".into(), json!(cache.prefetch_blocks));
    m.insert("prefetch_hits".into(), json!(cache.promotions));

    m.insert(
        "prefetch_cached_bytes".into(),
        json!(cache.speculative_bytes),
    );
}

pub fn configuration_fields(
    m: &mut Map<String, Value>,
    config: &Config,
    cache: &CacheStats,
    memory: Option<(u64, u64)>,
) {
    m.insert("configured_cache_bytes".into(), json!(config.cache_bytes()));

    m.insert(
        "prefetch_bytes".into(),
        json!(config.prefetch_bytes().min(cache.budget / 4)),
    );

    m.insert("memory_guard".into(), json!(config.memory_guard));

    m.insert(
        "memory_reserve_bytes".into(),
        json!(u64::from(config.reserve_mib) * 1048576),
    );

    m.insert("memory_known".into(), json!(memory.is_some()));

    if let Some((total, available)) = memory {
        m.insert("memory_total".into(), json!(total));
        m.insert("memory_available".into(), json!(available));
    }
}

pub fn execute(
    request: &Request,
    config: &Config,
    dispatcher: &DataDispatcher,
    engine: &ReadEngine,
    stats: &ServerStats,
    mirror: MirrorStats,
    clients: &ClientRegistry,
    prefetch: WorkerStats,
) -> Option<Reply> {
    if request.op != OP_STATS {
        return None;
    }

    match classify(request) {
        Ok(Operation::Stats) => {}
        Err(status) => return Some(Reply::error(status)),
        _ => return Some(Reply::error(STATUS_INVALID)),
    }

    let cache = engine.cache().stats();

    let mut m = Map::new();

    legacy_cache_fields(&mut m, &cache);

    configuration_fields(&mut m, config, &cache, memory_info());

    m.extend(stats.snapshot(engine.stats(), cache, engine.shared_stats()));

    let (prefetch_bytes, prefetch_blocks) = engine.prefetch_disk_stats();

    m.insert("prefetch_disk_bytes".into(), json!(prefetch_bytes));

    m.insert("rust_prefetch_disk_blocks".into(), json!(prefetch_blocks));

    m.insert("rust_prefetch_queued".into(), json!(prefetch.queue.queued));

    m.insert(
        "rust_prefetch_dropped".into(),
        json!(prefetch.queue.dropped),
    );

    m.insert("rust_prefetch_jobs".into(), json!(prefetch.jobs));

    m.insert("rust_prefetch_loaded".into(), json!(prefetch.loaded));

    m.insert("rust_prefetch_skipped".into(), json!(prefetch.skipped));

    m.insert("rust_prefetch_errors".into(), json!(prefetch.errors));

    m.insert("rust_prefetch_pauses".into(), json!(prefetch.pauses));

    let catalogue = dispatcher.snapshot();

    m.insert("files".into(), json!(catalogue.file_count()));

    m.insert("games".into(), json!(catalogue.game_count()));

    // Advertise only implemented capabilities.
    m.insert("mirror_read_v1".into(), json!(true));
    m.insert("mirror_plan_v1".into(), json!(false));
    m.insert("mirror_active".into(), json!(false));
    m.insert("mirror_requests".into(), json!(mirror.requests));
    m.insert("mirror_hints".into(), json!(mirror.hints));
    m.insert("mirror_restored".into(), json!(mirror.restored));
    m.insert("package_catalogue_v1".into(), json!(true));
    m.insert(
        "package_read_v1".into(),
        json!(crate::package_transfer::enabled()),
    );

    let (active, peers) = clients.snapshot();

    m.insert("connections".into(), json!(active));
    m.insert("clients".into(), json!(peers));

    m.insert("learning".into(), json!({"mode": "off"}));

    match serde_json::to_vec(&m) {
        Ok(body) if body.len() <= MAX_PAYLOAD as usize => Some(Reply::ok(0, body)),

        Ok(_) => Some(Reply::error(STATUS_OVERFLOW)),

        Err(_) => Some(Reply::error(STATUS_IO)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cache::RamCache;
    use std::sync::Arc;

    #[test]
    fn legacy_cache_keys() {
        let cache = RamCache::new(1048576);
        let mut m = Map::new();

        legacy_cache_fields(&mut m, &cache.stats());

        assert_eq!(m["budget_bytes"], json!(1048576));
        assert_eq!(m["cache_bytes"], json!(0));
        assert_eq!(m["hits"], json!(0));
        assert_eq!(m["misses"], json!(0));
        assert_eq!(m["evictions"], json!(0));
        assert_eq!(m["prefetch_hits"], json!(0));
        assert_eq!(m["prefetch_cached_bytes"], json!(0));

        assert_eq!(m["prefetch_blocks"], json!(0));
    }

    #[test]
    fn legacy_prefetch_limit() {
        let config = Config {
            cache_mib: 4,
            prefetch_mib: 8,
            ..Config::default()
        };

        let cache = RamCache::new(4 * 1048576);
        let mut m = Map::new();

        configuration_fields(
            &mut m,
            &config,
            &cache.stats(),
            Some((1000000000, 500000000)),
        );

        assert_eq!(m["configured_cache_bytes"], json!(4194304),);

        assert_eq!(m["prefetch_bytes"], json!(1048576),);

        assert_eq!(m["memory_known"], json!(true));
        assert_eq!(m["memory_total"], json!(1000000000));
        assert_eq!(m["memory_available"], json!(500000000));
    }

    #[test]
    fn unknown_memory_is_not_invented() {
        let config = Config::default();
        let cache = RamCache::new(config.cache_bytes());
        let mut m = Map::new();

        configuration_fields(&mut m, &config, &cache.stats(), None);

        assert_eq!(m["memory_known"], json!(false));
        assert!(!m.contains_key("memory_total"));
        assert!(!m.contains_key("memory_available"));
    }

    #[test]
    fn stats_response() {
        let config = Config::default();

        let engine = Arc::new(ReadEngine::new(Arc::new(RamCache::new(
            config.cache_bytes(),
        ))));

        let dispatcher = DataDispatcher::new(config.clone(), Arc::clone(&engine)).unwrap();

        let stats = ServerStats::new();

        let request = Request {
            op: OP_STATS,
            id: 42,
            offset: 0,
            length: 0,
            payload: Vec::new(),
        };

        let reply = execute(
            &request,
            &config,
            &dispatcher,
            &engine,
            &stats,
            MirrorStats {
                requests: 12,
                hints: 3,
                restored: 7,
            },
            &ClientRegistry::new(),
            WorkerStats {
                queue: crate::prefetch::PrefetchStats {
                    queued: 12,
                    dropped: 3,
                },
                jobs: 10,
                loaded: 24,
                skipped: 5,
                errors: 1,
                pauses: 2,
            },
        )
        .unwrap();

        assert_eq!(reply.status, STATUS_OK);

        let body: Value = serde_json::from_slice(&reply.body).unwrap();

        assert_eq!(body["connections"], json!(0));
        assert_eq!(body["clients"], json!({}));
        assert_eq!(body["prefetch_blocks"], json!(0));
        assert_eq!(body["prefetch_disk_bytes"], json!(0));
        assert_eq!(body["rust_prefetch_disk_blocks"], json!(0));
        assert_eq!(body["rust_prefetch_queued"], json!(12));
        assert_eq!(body["rust_prefetch_dropped"], json!(3));
        assert_eq!(body["rust_prefetch_jobs"], json!(10));
        assert_eq!(body["rust_prefetch_loaded"], json!(24));
        assert_eq!(body["rust_prefetch_skipped"], json!(5));
        assert_eq!(body["rust_prefetch_errors"], json!(1));
        assert_eq!(body["rust_prefetch_pauses"], json!(2));
        assert_eq!(body["files"], json!(0));
        assert_eq!(body["games"], json!(0));
        assert_eq!(body["mirror_read_v1"], json!(true));
        assert_eq!(body["mirror_plan_v1"], json!(false));
        assert_eq!(body["mirror_active"], json!(false));
        assert_eq!(body["mirror_requests"], json!(12));
        assert_eq!(body["mirror_hints"], json!(3));
        assert_eq!(body["mirror_restored"], json!(7));
        assert_eq!(body["package_catalogue_v1"], json!(true));
        assert_eq!(
            body["package_read_v1"],
            json!(crate::package_transfer::enabled())
        );
        assert_eq!(body["learning"]["mode"], json!("off"));

        let mut wire = Vec::new();

        reply.write(&mut wire, request.id).unwrap();

        assert_eq!(&wire[..4], b"BNP2");
        assert_eq!(&wire[8..12], &42u32.to_be_bytes());
    }
}
