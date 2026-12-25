// SPDX-License-Identifier: GPL-3.0-or-later

use crate::cache::BLOCK_BYTES;
use crate::catalogue::Row;
use crate::prefetch::{PrefetchQueue, PrefetchStats, SequentialState, plan, prefetch_blocks};
use crate::reader::ReadEngine;

use std::io;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::mpsc::RecvTimeoutError;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

const BLOCK: u64 = BLOCK_BYTES as u64;

#[derive(Default)]
struct Counters {
    jobs: AtomicU64,
    loaded: AtomicU64,
    skipped: AtomicU64,
    errors: AtomicU64,
    pauses: AtomicU64,
}

#[derive(Debug, Clone, Copy, Default)]
pub struct WorkerStats {
    pub queue: PrefetchStats,
    pub jobs: u64,
    pub loaded: u64,
    pub skipped: u64,
    pub errors: u64,
    pub pauses: u64,
}

pub struct PrefetchWorker {
    engine: Arc<ReadEngine>,
    queue: PrefetchQueue,
    stop: Arc<AtomicBool>,
    configured: Arc<AtomicU32>,
    adaptive: AtomicBool,
    counters: Arc<Counters>,
    thread: Option<JoinHandle<()>>,
}

impl PrefetchWorker {
    pub fn start(engine: Arc<ReadEngine>, configured_mib: u32, adaptive: bool) -> io::Result<Self> {
        let (queue, receiver) = PrefetchQueue::new();

        let stop = Arc::new(AtomicBool::new(false));
        let configured = Arc::new(AtomicU32::new(configured_mib.min(64)));

        let counters = Arc::new(Counters::default());

        let thread = {
            let engine = Arc::clone(&engine);
            let stop = Arc::clone(&stop);
            let configured = Arc::clone(&configured);
            let counters = Arc::clone(&counters);

            thread::Builder::new()
                .name("monkey-prefetch".into())
                .spawn(move || {
                    let mut paused_until = Instant::now();

                    while !stop.load(Ordering::Acquire) {
                        let job = match receiver.recv_timeout(Duration::from_millis(100)) {
                            Ok(job) => job,
                            Err(RecvTimeoutError::Timeout) => {
                                continue;
                            }
                            Err(RecvTimeoutError::Disconnected) => {
                                break;
                            }
                        };

                        if stop.load(Ordering::Acquire) {
                            break;
                        }

                        if Instant::now() < paused_until {
                            counters
                                .skipped
                                .fetch_add(u64::from(job.blocks), Ordering::Relaxed);
                            continue;
                        }

                        counters.jobs.fetch_add(1, Ordering::Relaxed);

                        for n in 0..job.blocks {
                            if stop.load(Ordering::Acquire) {
                                break;
                            }

                            let mib = configured.load(Ordering::Relaxed);

                            let budget = engine.cache().stats().budget;

                            let limit = prefetch_blocks(mib, budget, false, 1);

                            if n >= limit {
                                break;
                            }

                            let Some(offset) = job.offset.checked_add(u64::from(n) * BLOCK) else {
                                break;
                            };

                            if offset >= job.row.size {
                                break;
                            }

                            let started = Instant::now();

                            match engine.prefetch_block(&job.row, offset) {
                                Ok(true) => {
                                    counters.loaded.fetch_add(1, Ordering::Relaxed);
                                }

                                Ok(false) => {
                                    counters.skipped.fetch_add(1, Ordering::Relaxed);
                                }

                                Err(_) => {
                                    counters.errors.fetch_add(1, Ordering::Relaxed);

                                    counters.pauses.fetch_add(1, Ordering::Relaxed);

                                    paused_until = Instant::now() + Duration::from_secs(2);

                                    break;
                                }
                            }

                            if started.elapsed() >= Duration::from_millis(25) {
                                counters.pauses.fetch_add(1, Ordering::Relaxed);

                                paused_until = Instant::now() + Duration::from_millis(250);

                                break;
                            }
                        }
                    }
                })?
        };

        Ok(Self {
            engine,
            queue,
            stop,
            configured,
            adaptive: AtomicBool::new(adaptive),
            counters,
            thread: Some(thread),
        })
    }

    pub fn configure(&self, mib: u32, adaptive: bool) {
        self.configured.store(mib.min(64), Ordering::Relaxed);

        self.adaptive.store(adaptive, Ordering::Relaxed);
    }

    pub fn observe(
        &self,
        state: &mut SequentialState,
        row: &Row,
        offset: u64,
        length: u64,
    ) -> bool {
        if self.stop.load(Ordering::Acquire) {
            return false;
        }

        let streak = state.observe(&row.revision, offset, length);

        // Random reads do not need a cache budget lookup.
        if streak == 0 {
            return false;
        }

        let configured = self.configured.load(Ordering::Relaxed);

        // Disabled prefetch must not lock the cache.
        if configured == 0 {
            return false;
        }

        // No speculative work beyond the final block.
        let Some(end) = offset.checked_add(length) else {
            return false;
        };

        if end >= row.size {
            return false;
        }

        let Some(start) = end.div_ceil(BLOCK).checked_mul(BLOCK) else {
            return false;
        };

        if start >= row.size {
            return false;
        }

        let blocks = prefetch_blocks(
            configured,
            self.engine.cache().stats().budget,
            self.adaptive.load(Ordering::Relaxed),
            streak,
        );

        let Some(job) = plan(row, offset, length, blocks) else {
            return false;
        };

        self.queue.submit(job)
    }

    pub fn stats(&self) -> WorkerStats {
        let c = &self.counters;

        WorkerStats {
            queue: self.queue.stats(),
            jobs: c.jobs.load(Ordering::Relaxed),
            loaded: c.loaded.load(Ordering::Relaxed),
            skipped: c.skipped.load(Ordering::Relaxed),
            errors: c.errors.load(Ordering::Relaxed),
            pauses: c.pauses.load(Ordering::Relaxed),
        }
    }

    pub fn shutdown(&mut self) -> thread::Result<()> {
        self.stop.store(true, Ordering::Release);

        if let Some(thread) = self.thread.take() {
            thread.join()?;
        }

        Ok(())
    }
}

impl Drop for PrefetchWorker {
    fn drop(&mut self) {
        let _ = self.shutdown();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cache::RamCache;
    use crate::catalogue::Catalogue;
    use crate::config::{Config, Root};
    use std::fs;
    use std::path::PathBuf;

    static NEXT: AtomicU64 = AtomicU64::new(0);

    struct Fixture {
        root: PathBuf,
        catalogue: Catalogue,
    }

    impl Fixture {
        fn new() -> Self {
            let root = std::env::temp_dir().join(format!(
                "monkey-prefetch-worker-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));

            fs::create_dir(&root).unwrap();
            fs::create_dir(root.join("sce_sys")).unwrap();

            fs::write(root.join("eboot.bin"), b"fixture").unwrap();

            fs::write(root.join("ampr_zstd.index"), b"index").unwrap();

            fs::write(root.join("sce_sys/param.json"), b"{}").unwrap();

            fs::write(root.join("data.pak"), vec![42u8; BLOCK_BYTES * 8]).unwrap();

            let config = Config {
                roots: vec![Root {
                    path: root.to_string_lossy().into_owned(),
                    alias: String::new(),
                }],
                ..Config::default()
            };

            let catalogue = Catalogue::scan(&config).unwrap();

            Self { root, catalogue }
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

    #[test]
    fn background_prefetch() {
        let t = Fixture::new();

        let engine = Arc::new(ReadEngine::new(Arc::new(RamCache::new(32 * BLOCK))));

        let mut worker = PrefetchWorker::start(Arc::clone(&engine), 8, true).unwrap();

        let mut state = SequentialState::default();

        assert!(!worker.observe(&mut state, t.row(), 0, BLOCK));

        assert!(worker.observe(&mut state, t.row(), BLOCK, BLOCK));

        let deadline = Instant::now() + Duration::from_secs(5);

        while worker.stats().loaded == 0 {
            assert!(Instant::now() < deadline);

            thread::sleep(Duration::from_millis(5));
        }

        worker.shutdown().unwrap();

        assert!(worker.stats().loaded >= 1);
        assert!(engine.cache().stats().speculative_bytes >= BLOCK);

        let data = engine.read(t.row(), 2 * BLOCK, 100).unwrap();

        assert_eq!(data, vec![42u8; 100]);
        assert!(engine.cache().stats().promotions >= 1);
    }

    #[test]
    fn disabled_prefetch() {
        let t = Fixture::new();

        let engine = Arc::new(ReadEngine::new(Arc::new(RamCache::new(32 * BLOCK))));

        let mut worker = PrefetchWorker::start(engine, 0, true).unwrap();

        let mut state = SequentialState::default();

        worker.observe(&mut state, t.row(), 0, BLOCK);

        assert!(!worker.observe(&mut state, t.row(), BLOCK, BLOCK));

        assert_eq!(worker.stats().queue.queued, 0);

        worker.shutdown().unwrap();
    }

    #[test]
    fn live_configuration() {
        let t = Fixture::new();

        let engine = Arc::new(ReadEngine::new(Arc::new(RamCache::new(32 * BLOCK))));

        let mut worker = PrefetchWorker::start(engine, 8, true).unwrap();

        worker.configure(0, false);

        let mut state = SequentialState::default();

        worker.observe(&mut state, t.row(), 0, BLOCK);

        assert!(!worker.observe(&mut state, t.row(), BLOCK, BLOCK));

        worker.shutdown().unwrap();
    }

    #[test]
    fn random_reads_do_not_queue_prefetch() {
        let t = Fixture::new();

        let engine = Arc::new(ReadEngine::new(Arc::new(RamCache::new(32 * BLOCK))));

        let mut worker = PrefetchWorker::start(engine, 8, true).unwrap();

        let mut state = SequentialState::default();

        for offset in [0, 4 * BLOCK, BLOCK, 6 * BLOCK] {
            assert!(!worker.observe(&mut state, t.row(), offset, BLOCK,));
        }

        assert_eq!(worker.stats().queue.queued, 0);

        worker.shutdown().unwrap();
    }

    #[test]
    fn eof_does_not_queue_prefetch() {
        let t = Fixture::new();

        let engine = Arc::new(ReadEngine::new(Arc::new(RamCache::new(32 * BLOCK))));

        let mut worker = PrefetchWorker::start(engine, 8, true).unwrap();

        let mut state = SequentialState::default();

        assert!(!worker.observe(&mut state, t.row(), 6 * BLOCK, BLOCK,));

        assert!(!worker.observe(&mut state, t.row(), 7 * BLOCK, BLOCK,));

        assert_eq!(worker.stats().queue.queued, 0);

        worker.shutdown().unwrap();
    }

    #[test]
    fn clean_shutdown() {
        let engine = Arc::new(ReadEngine::new(Arc::new(RamCache::new(0))));

        let mut worker = PrefetchWorker::start(engine, 0, false).unwrap();

        worker.shutdown().unwrap();
        worker.shutdown().unwrap();
    }
}
