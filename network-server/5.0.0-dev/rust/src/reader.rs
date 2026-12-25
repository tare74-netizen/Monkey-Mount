// SPDX-License-Identifier: GPL-3.0-or-later

use crate::cache::{BLOCK_BYTES, CacheClass, CacheKey, RamCache};
use crate::catalogue::{Row, open_row, verify_row};
use crate::platform::read_at;
use crate::shared_reads::{SharedReads, SharedStats};
use std::fs::File;
use std::io;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;

const MAX_READ: usize = 4 * 1024 * 1024;
const BLOCK: u64 = BLOCK_BYTES as u64;

#[derive(Debug, Clone, Copy, Default)]
pub struct ReadStats {
    pub requests: u64,
    pub errors: u64,
    pub sent_bytes: u64,
    pub disk_bytes: u64,
    pub disk_reads: u64,
    pub latency_us: u64,
    pub active: u64,
}

#[derive(Default)]
struct Counters {
    requests: AtomicU64,
    errors: AtomicU64,
    sent_bytes: AtomicU64,
    disk_bytes: AtomicU64,
    disk_reads: AtomicU64,
    prefetch_disk_bytes: AtomicU64,
    prefetch_disk_blocks: AtomicU64,
    latency_us: AtomicU64,
    active: AtomicU64,
}

struct Active<'a>(&'a AtomicU64);

impl Drop for Active<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::Relaxed);
    }
}

pub struct ReadEngine {
    cache: Arc<RamCache>,
    counters: Counters,
    shared: SharedReads,
}

fn invalid(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message)
}

impl ReadEngine {
    pub fn new(cache: Arc<RamCache>) -> Self {
        Self {
            cache,
            counters: Counters::default(),
            shared: SharedReads::new(),
        }
    }

    pub fn cache(&self) -> &Arc<RamCache> {
        &self.cache
    }

    pub fn shared_stats(&self) -> SharedStats {
        self.shared.stats()
    }

    fn load_block(
        &self,
        row: &Row,
        file: &File,
        offset: u64,
        class: CacheClass,
    ) -> io::Result<Option<Arc<[u8]>>> {
        if offset >= row.size || offset % BLOCK != 0 {
            return Err(invalid("Invalid block offset"));
        }

        let key = CacheKey {
            revision: row.revision.clone(),
            offset,
        };

        let speculative = class == CacheClass::Speculative;

        if speculative {
            if self.cache.contains(&key) {
                return Ok(None);
            }
        } else if let Some(data) = self.cache.get(&key) {
            return Ok(Some(data));
        }

        let result = self.shared.run(&key, speculative, || {
            // Recheck after acquiring the shared flight.
            // Do not count the internal lookup twice.
            if let Some(data) = self.cache.recheck(&key) {
                return Ok(data);
            }

            let length = (row.size - offset).min(BLOCK) as usize;

            let mut data = vec![0u8; length];

            read_at(file, &mut data, offset)?;

            if speculative {
                self.counters
                    .prefetch_disk_bytes
                    .fetch_add(length as u64, Ordering::Relaxed);

                self.counters
                    .prefetch_disk_blocks
                    .fetch_add(1, Ordering::Relaxed);
            }

            self.counters.disk_reads.fetch_add(1, Ordering::Relaxed);

            self.counters
                .disk_bytes
                .fetch_add(length as u64, Ordering::Relaxed);

            verify_row(row, file)?;

            let data: Arc<[u8]> = data.into();

            self.cache.insert(key.clone(), Arc::clone(&data), class);

            Ok(data)
        })?;

        // Demand joining speculative work promotes its data.
        if !speculative {
            if let Some(data) = &result {
                self.cache.insert(key, Arc::clone(data), CacheClass::Demand);
            }
        }

        Ok(result)
    }

    fn read_inner(&self, row: &Row, offset: u64, length: usize) -> io::Result<Vec<u8>> {
        if length > MAX_READ {
            return Err(invalid("Read exceeds 4 MiB"));
        }

        if offset > row.size {
            return Err(invalid("Offset exceeds file size"));
        }

        let file = open_row(row)?;

        let length = (length as u64).min(row.size - offset) as usize;

        if length == 0 {
            return Ok(Vec::new());
        }

        let mut output = Vec::with_capacity(length);
        let mut position = offset;

        while output.len() < length {
            let block_offset = position / BLOCK * BLOCK;

            let data = self
                .load_block(row, &file, block_offset, CacheClass::Demand)?
                .ok_or_else(|| io::Error::other("Demand read returned no data"))?;

            let start = (position - block_offset) as usize;

            if start >= data.len() {
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "Invalid cached block length",
                ));
            }

            let count = (length - output.len()).min(data.len() - start);

            output.extend_from_slice(&data[start..start + count]);

            position += count as u64;
        }

        verify_row(row, &file)?;

        Ok(output)
    }

    pub fn read(&self, row: &Row, offset: u64, length: usize) -> io::Result<Vec<u8>> {
        let start = Instant::now();

        self.counters.requests.fetch_add(1, Ordering::Relaxed);

        self.counters.active.fetch_add(1, Ordering::Relaxed);

        let _active = Active(&self.counters.active);

        let result = self.read_inner(row, offset, length);

        self.counters.latency_us.fetch_add(
            start.elapsed().as_micros().min(u64::MAX as u128) as u64,
            Ordering::Relaxed,
        );

        match &result {
            Ok(data) => {
                self.counters
                    .sent_bytes
                    .fetch_add(data.len() as u64, Ordering::Relaxed);
            }
            Err(_) => {
                self.counters.errors.fetch_add(1, Ordering::Relaxed);
            }
        }

        result
    }

    pub fn prefetch_block(&self, row: &Row, offset: u64) -> io::Result<bool> {
        if offset >= row.size || offset % BLOCK != 0 {
            return Err(invalid("Invalid prefetch offset"));
        }

        let key = CacheKey {
            revision: row.revision.clone(),
            offset,
        };

        if self.cache.contains(&key) {
            return Ok(false);
        }

        let length = (row.size - offset).min(BLOCK);
        let stats = self.cache.stats();

        if length > stats.budget / 4 || stats.demand_bytes.saturating_add(length) > stats.budget {
            return Ok(false);
        }

        let file = open_row(row)?;

        self.load_block(row, &file, offset, CacheClass::Speculative)?;

        Ok(self.cache.contains(&key))
    }

    pub fn prefetch_disk_stats(&self) -> (u64, u64) {
        (
            self.counters.prefetch_disk_bytes.load(Ordering::Relaxed),
            self.counters.prefetch_disk_blocks.load(Ordering::Relaxed),
        )
    }

    pub fn stats(&self) -> ReadStats {
        let c = &self.counters;

        ReadStats {
            requests: c.requests.load(Ordering::Relaxed),
            errors: c.errors.load(Ordering::Relaxed),
            sent_bytes: c.sent_bytes.load(Ordering::Relaxed),
            disk_bytes: c.disk_bytes.load(Ordering::Relaxed),
            disk_reads: c.disk_reads.load(Ordering::Relaxed),
            latency_us: c.latency_us.load(Ordering::Relaxed),
            active: c.active.load(Ordering::Relaxed),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::catalogue::Catalogue;
    use crate::config::{Config, Root};
    use std::fs;
    use std::path::PathBuf;
    use std::sync::atomic::AtomicU64;

    static NEXT: AtomicU64 = AtomicU64::new(0);

    struct Fixture {
        root: PathBuf,
        data: Vec<u8>,
        catalogue: Catalogue,
    }

    impl Fixture {
        fn new() -> Self {
            let root = std::env::temp_dir().join(format!(
                "monkey-reader-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));

            fs::create_dir(&root).unwrap();
            fs::create_dir(root.join("sce_sys")).unwrap();

            fs::write(root.join("eboot.bin"), b"fixture").unwrap();

            fs::write(root.join("ampr_zstd.index"), b"fixture").unwrap();

            fs::write(root.join("sce_sys/param.json"), b"{}").unwrap();

            let data: Vec<u8> = (0..BLOCK_BYTES * 3 + 123)
                .map(|n| (n % 251) as u8)
                .collect();

            fs::write(root.join("data.pak"), &data).unwrap();

            let config = Config {
                roots: vec![Root {
                    path: root.to_string_lossy().into_owned(),
                    alias: String::new(),
                }],
                ..Config::default()
            };

            let catalogue = Catalogue::scan(&config).unwrap();

            Self {
                root,
                data,
                catalogue,
            }
        }

        fn row(&self) -> &Row {
            self.catalogue.lookup("data.pak").unwrap()
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.root);
        }
    }

    fn engine() -> ReadEngine {
        ReadEngine::new(Arc::new(RamCache::new(16 * BLOCK)))
    }

    #[test]
    fn prefetch_disk_accounting() {
        let t = Fixture::new();
        let e = engine();

        assert_eq!(e.prefetch_disk_stats(), (0, 0));

        e.read(t.row(), 0, 100).unwrap();

        assert_eq!(e.prefetch_disk_stats(), (0, 0));

        assert!(e.prefetch_block(t.row(), BLOCK).unwrap());

        assert_eq!(e.prefetch_disk_stats(), (BLOCK, 1));

        assert!(!e.prefetch_block(t.row(), BLOCK).unwrap());

        assert_eq!(e.prefetch_disk_stats(), (BLOCK, 1));

        e.read(t.row(), BLOCK, 100).unwrap();

        assert_eq!(e.prefetch_disk_stats(), (BLOCK, 1));

        assert_eq!(e.stats().disk_bytes, 2 * BLOCK);
    }

    #[test]
    fn exact_read() {
        let t = Fixture::new();
        let e = engine();

        let data = e.read(t.row(), 100, 1000).unwrap();

        assert_eq!(data, t.data[100..1100]);
    }

    #[test]
    fn cross_block_read() {
        let t = Fixture::new();
        let e = engine();

        let start = BLOCK_BYTES - 17;

        let data = e.read(t.row(), start as u64, 4096).unwrap();

        assert_eq!(data, t.data[start..start + 4096]);
        assert_eq!(e.stats().disk_reads, 2);
    }

    #[test]
    fn eof_clamp() {
        let t = Fixture::new();
        let e = engine();

        let start = t.data.len() - 50;

        let data = e.read(t.row(), start as u64, 4096).unwrap();

        assert_eq!(data, t.data[start..]);
        assert_eq!(data.len(), 50);
    }

    #[test]
    fn exact_eof() {
        let t = Fixture::new();
        let e = engine();

        assert!(
            e.read(t.row(), t.data.len() as u64, 100)
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn rejects_invalid_request() {
        let t = Fixture::new();
        let e = engine();

        assert!(e.read(t.row(), t.data.len() as u64 + 1, 100).is_err());

        assert!(e.read(t.row(), 0, MAX_READ + 1).is_err());

        assert_eq!(e.stats().errors, 2);
    }

    #[test]
    fn cache_avoids_second_disk_read() {
        let t = Fixture::new();
        let e = engine();

        let first = e.read(t.row(), 100, 4096).unwrap();
        let second = e.read(t.row(), 100, 4096).unwrap();

        assert_eq!(first, second);
        assert_eq!(e.stats().disk_reads, 1);
        assert_eq!(e.cache().stats().hits, 1);
        assert_eq!(e.cache().stats().misses, 1);
    }

    #[test]
    fn prefetch_promotes_on_demand() {
        let t = Fixture::new();
        let e = engine();

        assert!(e.prefetch_block(t.row(), 0).unwrap());

        assert_eq!(e.cache().stats().speculative_bytes, BLOCK);

        e.read(t.row(), 0, 100).unwrap();

        assert_eq!(e.cache().stats().speculative_bytes, 0);

        assert_eq!(e.stats().disk_reads, 1);
    }

    #[test]
    fn disabled_cache_still_reads() {
        let t = Fixture::new();

        let e = ReadEngine::new(Arc::new(RamCache::new(0)));

        let data = e.read(t.row(), 0, 100).unwrap();

        assert_eq!(data, t.data[..100]);
        assert_eq!(e.cache().stats().used, 0);
    }

    #[test]
    fn changed_file_rejected_even_with_cache() {
        let t = Fixture::new();
        let e = engine();

        e.read(t.row(), 0, 100).unwrap();

        fs::write(t.root.join("data.pak"), b"changed").unwrap();

        assert!(e.read(t.row(), 0, 100).is_err());
    }

    #[test]
    fn parallel_reads() {
        let t = Fixture::new();
        let e = engine();

        std::thread::scope(|scope| {
            for n in 0..8usize {
                let t = &t;
                let e = &e;

                scope.spawn(move || {
                    let start = n * 10000;

                    let data = e.read(t.row(), start as u64, 4096).unwrap();

                    assert_eq!(data, t.data[start..start + 4096]);
                });
            }
        });

        assert_eq!(e.stats().requests, 8);
        assert_eq!(e.stats().errors, 0);
        assert_eq!(e.stats().active, 0);
    }
}

#[cfg(test)]
mod shared_integration_tests {
    use super::*;
    use crate::catalogue::Catalogue;
    use crate::config::{Config, Root};
    use std::fs;
    use std::sync::Barrier;

    #[test]
    fn concurrent_demand_uses_one_disk_block() {
        let root =
            std::env::temp_dir().join(format!("monkey-shared-integration-{}", std::process::id()));

        fs::create_dir(&root).unwrap();

        struct Cleanup(std::path::PathBuf);

        impl Drop for Cleanup {
            fn drop(&mut self) {
                let _ = fs::remove_dir_all(&self.0);
            }
        }

        let _cleanup = Cleanup(root.clone());

        fs::create_dir(root.join("sce_sys")).unwrap();
        fs::write(root.join("eboot.bin"), b"fixture").unwrap();
        fs::write(root.join("ampr_zstd.index"), b"index").unwrap();
        fs::write(root.join("sce_sys/param.json"), b"{}").unwrap();

        let data = vec![42u8; BLOCK_BYTES];

        fs::write(root.join("data.pak"), &data).unwrap();

        let config = Config {
            roots: vec![Root {
                path: root.to_string_lossy().into_owned(),
                alias: String::new(),
            }],
            ..Config::default()
        };

        let catalogue = Catalogue::scan(&config).unwrap();
        let row = catalogue.lookup("data.pak").unwrap();

        let engine = ReadEngine::new(Arc::new(RamCache::new(8 * BLOCK)));

        let barrier = Barrier::new(8);

        std::thread::scope(|scope| {
            for _ in 0..8 {
                scope.spawn(|| {
                    barrier.wait();

                    let result = engine.read(row, 0, BLOCK_BYTES).unwrap();

                    assert_eq!(result, data);
                });
            }
        });

        assert_eq!(engine.stats().requests, 8);
        assert_eq!(engine.stats().disk_reads, 1);
        assert_eq!(engine.stats().errors, 0);
        assert_eq!(engine.stats().active, 0);
    }
}
