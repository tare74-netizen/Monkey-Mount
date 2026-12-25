// SPDX-License-Identifier: GPL-3.0-or-later

use crate::cache::CacheStats;
use crate::reader::ReadStats;
use crate::shared_reads::SharedStats;

use serde_json::{Map, Value, json};
use std::collections::VecDeque;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

const EVENT_LOG_CAPACITY: usize = 128;
const EVENT_LOG_MAX_CHARS: usize = 512;

pub struct ServerStats {
    started: Instant,
    network_bytes: AtomicU64,
    successful_reads: AtomicU64,
    failures: AtomicU64,
    max_read_ns: AtomicU64,
    events: Mutex<VecDeque<String>>,
    last_pak: Mutex<String>,
}

impl Default for ServerStats {
    fn default() -> Self {
        Self::new()
    }
}

impl ServerStats {
    pub fn new() -> Self {
        Self {
            started: Instant::now(),
            network_bytes: AtomicU64::new(0),
            successful_reads: AtomicU64::new(0),
            failures: AtomicU64::new(0),
            max_read_ns: AtomicU64::new(0),
            events: Mutex::new(VecDeque::with_capacity(EVENT_LOG_CAPACITY)),
            last_pak: Mutex::new(String::new()),
        }
    }

    pub fn record_event(&self, message: &str) {
        let timestamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs();

        let message: String = message
            .chars()
            .take(EVENT_LOG_MAX_CHARS)
            .map(|c| if c.is_control() { ' ' } else { c })
            .collect();

        let entry = format!("[{timestamp}] {message}");

        let mut events = self.events.lock().unwrap();

        if events.len() >= EVENT_LOG_CAPACITY {
            events.pop_front();
        }

        events.push_back(entry);
    }

    pub fn event_log(&self) -> Vec<String> {
        self.events.lock().unwrap().iter().cloned().collect()
    }

    pub fn record_last_pak(&self, path: &str, suffix: &str) {
        if suffix != ".pak" {
            return;
        }

        let mut last = self.last_pak.lock().unwrap();

        if last.as_str() != path {
            last.clear();
            last.push_str(path);
        }
    }

    pub fn last_pak(&self) -> String {
        self.last_pak.lock().unwrap().clone()
    }

    pub fn record_read(&self, elapsed_ns: u64, success: bool) {
        self.max_read_ns.fetch_max(elapsed_ns, Ordering::Relaxed);

        if success {
            self.successful_reads.fetch_add(1, Ordering::Relaxed);
        }
    }

    pub fn record_failure(&self) {
        self.failures.fetch_add(1, Ordering::Relaxed);
    }

    pub fn record_sent(&self, bytes: u64) {
        self.network_bytes.fetch_add(bytes, Ordering::Relaxed);
    }

    pub fn snapshot(
        &self,
        read: ReadStats,
        cache: CacheStats,
        shared: SharedStats,
    ) -> Map<String, Value> {
        let mut m = Map::new();

        m.insert("log".into(), json!(self.event_log()));
        m.insert("last_pak".into(), json!(self.last_pak()));

        m.insert(
            "network_server_version".into(),
            json!(env!("CARGO_PKG_VERSION")),
        );

        m.insert("requests".into(), json!(read.requests));
        m.insert("disk_bytes".into(), json!(read.disk_bytes));

        m.insert(
            "read_ns".into(),
            json!(read.latency_us.saturating_mul(1000)),
        );

        m.insert(
            "network_bytes".into(),
            json!(self.network_bytes.load(Ordering::Relaxed)),
        );

        m.insert(
            "successful_reads".into(),
            json!(self.successful_reads.load(Ordering::Relaxed)),
        );

        m.insert(
            "failures".into(),
            json!(self.failures.load(Ordering::Relaxed)),
        );

        m.insert(
            "max_read_ns".into(),
            json!(self.max_read_ns.load(Ordering::Relaxed)),
        );

        m.insert("shared_read_joins".into(), json!(shared.joined));

        m.insert("shared_late_prefetch".into(), json!(shared.late_prefetch));

        m.insert("shared_speculative_skips".into(), json!(shared.skipped));

        m.insert("shared_speculative_retries".into(), json!(shared.retries));

        m.insert(
            "uptime_seconds".into(),
            json!(self.started.elapsed().as_secs()),
        );

        // Additional Rust diagnostics. Existing BNP2
        // fields retain their original meaning.

        m.insert("rust_disk_reads".into(), json!(read.disk_reads));
        m.insert("rust_active_reads".into(), json!(read.active));
        m.insert("rust_read_errors".into(), json!(read.errors));
        m.insert("rust_read_bytes".into(), json!(read.sent_bytes));

        m.insert("rust_cache_budget".into(), json!(cache.budget));
        m.insert("rust_cache_used".into(), json!(cache.used));
        m.insert("rust_cache_entries".into(), json!(cache.entries));
        m.insert("rust_cache_hits".into(), json!(cache.hits));
        m.insert("rust_cache_misses".into(), json!(cache.misses));
        m.insert("rust_cache_evictions".into(), json!(cache.evictions));
        m.insert("rust_cache_promotions".into(), json!(cache.promotions));

        m.insert("rust_cache_demand_bytes".into(), json!(cache.demand_bytes));

        m.insert(
            "rust_cache_speculative_bytes".into(),
            json!(cache.speculative_bytes),
        );

        m.insert("rust_shared_read_leaders".into(), json!(shared.leaders));

        m
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn snapshot(s: &ServerStats) -> Map<String, Value> {
        s.snapshot(
            ReadStats {
                requests: 4,
                errors: 1,
                sent_bytes: 4096,
                disk_bytes: 8192,
                disk_reads: 2,
                latency_us: 1200,
                active: 0,
            },
            CacheStats {
                prefetch_blocks: 0,
                budget: 1048576,
                used: 8192,
                demand_bytes: 8192,
                speculative_bytes: 0,
                entries: 2,
                hits: 3,
                misses: 2,
                promotions: 0,
                evictions: 0,
            },
            SharedStats {
                leaders: 2,
                joined: 3,
                late_prefetch: 2,
                skipped: 1,
                retries: 0,
            },
        )
    }

    #[test]
    fn legacy_field_names_and_units() {
        let s = ServerStats::new();
        let m = snapshot(&s);

        assert_eq!(m["shared_late_prefetch"], json!(2));

        assert_eq!(m["requests"], json!(4));
        assert_eq!(m["disk_bytes"], json!(8192));
        assert_eq!(m["read_ns"], json!(1200000));
        assert_eq!(m["shared_read_joins"], json!(3));
        assert_eq!(m["shared_speculative_skips"], json!(1));
    }

    #[test]
    fn network_bytes_are_separate() {
        let s = ServerStats::new();

        assert_eq!(snapshot(&s)["network_bytes"], json!(0));

        s.record_sent(1024);
        s.record_sent(2048);

        assert_eq!(snapshot(&s)["network_bytes"], json!(3072));
    }

    #[test]
    fn peak_latency_and_failures() {
        let s = ServerStats::new();

        s.record_read(1000, true);
        s.record_read(8000, true);
        s.record_read(2000, false);
        s.record_failure();

        let m = snapshot(&s);

        assert_eq!(m["max_read_ns"], json!(8000));
        assert_eq!(m["successful_reads"], json!(2));
        assert_eq!(m["failures"], json!(1));
    }

    #[test]
    fn concurrent_counters() {
        let s = ServerStats::new();

        std::thread::scope(|scope| {
            for _ in 0..8 {
                let s = &s;

                scope.spawn(move || {
                    for _ in 0..1000 {
                        s.record_sent(256);
                        s.record_read(1000, true);
                    }
                });
            }
        });

        let m = snapshot(&s);

        assert_eq!(m["successful_reads"], json!(8000));
        assert_eq!(m["network_bytes"], json!(2048000));
    }

    #[test]
    fn event_log_is_bounded_and_ordered() {
        let s = ServerStats::new();

        assert!(s.event_log().is_empty());
        assert_eq!(snapshot(&s)["log"], json!([]));

        for i in 0..200 {
            s.record_event(&format!("Event {i}"));
        }

        let events = s.event_log();

        assert_eq!(events.len(), EVENT_LOG_CAPACITY);
        assert!(events.first().unwrap().ends_with("Event 72"));
        assert!(events.last().unwrap().ends_with("Event 199"));
        assert_eq!(snapshot(&s)["log"], json!(events));
    }

    #[test]
    fn event_log_sanitizes_and_limits_messages() {
        let s = ServerStats::new();

        s.record_event("First\nSecond\rThird");

        let events = s.event_log();

        assert!(events[0].ends_with("First Second Third"));

        s.record_event(&"x".repeat(4096));

        let events = s.event_log();
        let message = events[1].split_once("] ").unwrap().1;

        assert_eq!(message.chars().count(), EVENT_LOG_MAX_CHARS);
    }

    #[test]
    fn unsupported_features_not_advertised() {
        let s = ServerStats::new();
        let m = snapshot(&s);

        assert!(!m.contains_key("mirror_read_v1"));
        assert!(!m.contains_key("package_read_v1"));
        assert!(!m.contains_key("go_heap_bytes"));
        assert!(!m.contains_key("go_sys_bytes"));
    }
}

#[cfg(test)]
mod last_pak_tests {
    use super::*;
    use std::sync::Arc;
    use std::thread;

    #[test]
    fn last_pak_initially_empty() {
        let s = ServerStats::new();

        assert_eq!(s.last_pak(), "");
    }

    #[test]
    fn last_pak_tracks_file_changes() {
        let s = ServerStats::new();

        s.record_last_pak("library/first.pak", ".pak");
        assert_eq!(s.last_pak(), "library/first.pak");

        s.record_last_pak("library/first.pak", ".pak");
        assert_eq!(s.last_pak(), "library/first.pak");

        s.record_last_pak("library/second.PAK", ".pak");
        assert_eq!(s.last_pak(), "library/second.PAK");
    }

    #[test]
    fn last_pak_ignores_other_suffixes() {
        let s = ServerStats::new();

        s.record_last_pak("library/first.pak", ".pak");
        s.record_last_pak("library/other.bin", ".bin");
        s.record_last_pak("library/other", "");

        assert_eq!(s.last_pak(), "library/first.pak");
    }

    #[test]
    fn last_pak_concurrent_updates() {
        let s = Arc::new(ServerStats::new());
        let mut workers = Vec::new();

        for i in 0..8 {
            let s = Arc::clone(&s);

            workers.push(thread::spawn(move || {
                let path = format!("library/file-{i}.pak");

                for _ in 0..100 {
                    s.record_last_pak(&path, ".pak");
                }
            }));
        }

        for worker in workers {
            worker.join().unwrap();
        }

        let last = s.last_pak();

        assert!((0..8).any(|i| { last == format!("library/file-{i}.pak") }));
    }
}
