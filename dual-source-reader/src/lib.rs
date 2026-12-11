// SPDX-License-Identifier: GPL-3.0-or-later
//! Generic read-only access to two immutable, byte-identical replicas.
//! No platform-specific runtime, transport protocol, or disk cache.
use std::{
    collections::VecDeque,
    io,
    panic::{catch_unwind, AssertUnwindSafe},
    sync::{mpsc, Arc, Condvar, Mutex},
    thread::{self, JoinHandle},
};

/// Implementations must support concurrent positional reads, and must enforce
/// their own finite I/O timeouts when the underlying device can hang.
pub trait Source: Send + Sync + 'static {
    fn read_exact_at(&self, offset: u64, out: &mut [u8]) -> io::Result<()>;
}

#[cfg(unix)]
impl Source for std::fs::File {
    fn read_exact_at(&self, offset: u64, out: &mut [u8]) -> io::Result<()> {
        std::os::unix::fs::FileExt::read_exact_at(self, out, offset)
    }
}

/// A pair of immutable sources whose content and length have been verified.
/// The caller must compute or authenticate both content identities independently;
/// equal names, sizes or unverified metadata are not sufficient.
pub struct VerifiedPair {
    sources: [Arc<dyn Source>; 2],
    size: u64,
}

impl VerifiedPair {
    pub fn from_verified_digests(
        a: Arc<dyn Source>, b: Arc<dyn Source>,
        size_a: u64, size_b: u64,
        sha256_a: [u8; 32], sha256_b: [u8; 32],
    ) -> io::Result<Self> {
        if size_a != size_b || sha256_a != sha256_b {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "replica identity mismatch"));
        }
        Ok(Self { sources: [a, b], size: size_a })
    }
}

#[derive(Debug, Clone, Copy)]
pub struct Config {
    pub workers: [usize; 2],
    pub chunk_bytes: usize,
    pub queue_depth: usize,
}

impl Default for Config {
    fn default() -> Self {
        Self { workers: [2, 2], chunk_bytes: 2 * 1024 * 1024, queue_depth: 16 }
    }
}

#[derive(Debug, Default, Clone, Copy)]
pub struct Stats {
    pub completed_bytes: [u64; 2],
    pub completed_reads: [u64; 2],
    pub errors: [u64; 2],
    pub retries: u64,
    pub peak_active: [usize; 2],
}

type Reply = (usize, io::Result<Vec<u8>>);

struct Job {
    offset: u64,
    index: usize,
    len: usize,
    only: Option<usize>,
    tx: mpsc::Sender<Reply>,
}

#[derive(Default)]
struct State {
    jobs: VecDeque<Job>,
    idle: [usize; 2],
    active: [usize; 2],
    // Positive means lane zero has been assigned more bytes recently.
    // Bound the debt so a long imbalance does not cause a repayment burst.
    debt: i64,
    closed: bool,
    stats: Stats,
}

struct Shared {
    pair: VerifiedPair,
    cfg: Config,
    state: Mutex<State>,
    work: Condvar,
    space: Condvar,
}

fn worker(shared: Arc<Shared>, lane: usize) {
    let other = 1 - lane;
    loop {
        let job = {
            let mut s = shared.state.lock().unwrap();
            s.idle[lane] += 1;
            shared.work.notify_all();
            loop {
                if s.closed && s.jobs.is_empty() {
                    s.idle[lane] -= 1;
                    return;
                }
                // Retry a failed range on the other replica before fresh work.
                let forced = s.jobs.iter().position(|j| j.only == Some(lane));
                let preferred = if lane == 0 { s.debt <= 0 } else { s.debt >= 0 };
                let normal = if s.idle[other] == 0 || preferred {
                    s.jobs.iter().position(|j| j.only.is_none())
                } else {
                    None
                };
                if let Some(pos) = forced.or(normal) {
                    let j = s.jobs.remove(pos).unwrap();
                    s.idle[lane] -= 1;
                    s.active[lane] += 1;
                    s.stats.peak_active[lane] = s.stats.peak_active[lane].max(s.active[lane]);
                    if j.only.is_none() {
                        let amount = j.len as i64;
                        let bound = 4 * shared.cfg.chunk_bytes as i64;
                        s.debt = (s.debt + if lane == 0 { amount } else { -amount })
                            .clamp(-bound, bound);
                    }
                    shared.space.notify_all();
                    shared.work.notify_all();
                    break j;
                }
                s = shared.work.wait(s).unwrap();
            }
        };

        let mut buf = vec![0u8; job.len];
        let result = catch_unwind(AssertUnwindSafe(|| {
            shared.pair.sources[lane].read_exact_at(job.offset, &mut buf)
        })).unwrap_or_else(|_| Err(io::Error::other("source panicked")));

        let mut s = shared.state.lock().unwrap();
        s.active[lane] -= 1;
        match result {
            Ok(()) => {
                s.stats.completed_bytes[lane] = s.stats.completed_bytes[lane].saturating_add(job.len as u64);
                s.stats.completed_reads[lane] = s.stats.completed_reads[lane].saturating_add(1);
                drop(s);
                let _ = job.tx.send((job.index, Ok(buf)));
            }
            Err(err) => {
                s.stats.errors[lane] = s.stats.errors[lane].saturating_add(1);
                if job.only.is_none() {
                    s.stats.retries = s.stats.retries.saturating_add(1);
                    // At most one extra queued retry per executing worker.
                    // Never block a worker waiting for space in its own queue.
                    s.jobs.push_front(Job { only: Some(other), ..job });
                    drop(s);
                } else {
                    drop(s);
                    let _ = job.tx.send((job.index, Err(err)));
                }
            }
        }
        shared.work.notify_all();
    }
}

/// Persistent bounded worker pool. No speculative reads or file writes.
/// A completed range is copied into its exact destination regardless of
/// completion order. Large requests are split, and concurrent callers share
/// the same workers. Failed ranges are retried once on the other source.
pub struct Reader {
    shared: Arc<Shared>,
    threads: Vec<JoinHandle<()>>,
}

impl Reader {
    pub fn new(pair: VerifiedPair, cfg: Config) -> io::Result<Self> {
        if cfg.workers.iter().any(|&n| !(1..=16).contains(&n))
            || !(1..=4 * 1024 * 1024).contains(&cfg.chunk_bytes)
            || !(1..=128).contains(&cfg.queue_depth)
        {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "invalid reader configuration"));
        }
        let shared = Arc::new(Shared {
            pair, cfg, state: Mutex::new(State::default()),
            work: Condvar::new(), space: Condvar::new(),
        });
        let mut reader = Self { shared, threads: Vec::new() };
        for lane in 0..2 {
            for id in 0..cfg.workers[lane] {
                let s = Arc::clone(&reader.shared);
                let t = thread::Builder::new().name(format!("replica-{lane}-{id}"))
                    .spawn(move || worker(s, lane))?;
                reader.threads.push(t);
            }
        }
        // Both lanes are ready before the first caller can submit a request.
        {
            let mut s = reader.shared.state.lock().unwrap();
            while s.idle[0] + s.idle[1] < cfg.workers[0] + cfg.workers[1] {
                s = reader.shared.work.wait(s).unwrap();
            }
        }
        Ok(reader)
    }

    pub fn stats(&self) -> Stats {
        self.shared.state.lock().unwrap().stats
    }

    /// On error the output may be partially filled; discard it. No successful
    /// return is possible until every requested byte has arrived.
    pub fn read_exact_at(&self, offset: u64, out: &mut [u8]) -> io::Result<()> {
        let end = offset.checked_add(out.len() as u64)
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "range overflow"))?;
        if end > self.shared.pair.size {
            return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "range outside source"));
        }
        let chunk = self.shared.cfg.chunk_bytes;
        let (tx, rx) = mpsc::channel::<Reply>();
        let mut next = 0usize;
        let mut pending = 0usize;
        let mut error = None;
        while next < out.len() || pending != 0 {
            while error.is_none() && next < out.len() && pending < self.shared.cfg.queue_depth {
                let len = chunk.min(out.len() - next);
                let j = Job { offset: offset + next as u64, index: next, len, only: None, tx: tx.clone() };
                let mut s = self.shared.state.lock().unwrap();
                while s.jobs.len() >= self.shared.cfg.queue_depth {
                    s = self.shared.space.wait(s).unwrap();
                }
                s.jobs.push_back(j);
                self.shared.work.notify_all();
                next += len;
                pending += 1;
            }
            if pending == 0 {
                break;
            }
            let (index, result) = rx.recv().map_err(|_| io::Error::other("reader stopped"))?;
            pending -= 1;
            match result {
                Ok(data) => out[index..index + data.len()].copy_from_slice(&data),
                Err(err) => if error.is_none() { error = Some(err); },
            }
        }
        match error { Some(err) => Err(err), None => Ok(()) }
    }
}

impl Drop for Reader {
    fn drop(&mut self) {
        {
            let mut s = self.shared.state.lock().unwrap();
            s.closed = true;
        }
        self.shared.work.notify_all();
        for t in self.threads.drain(..) {
            let _ = t.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{sync::atomic::{AtomicUsize, Ordering}, time::Duration};

    struct Mem {
        data: Arc<Vec<u8>>,
        fail: bool,
        calls: AtomicUsize,
    }

    impl Source for Mem {
        fn read_exact_at(&self, offset: u64, out: &mut [u8]) -> io::Result<()> {
            self.calls.fetch_add(1, Ordering::Relaxed);
            if self.fail { return Err(io::Error::other("injected failure")); }
            thread::sleep(Duration::from_millis(2));
            out.copy_from_slice(&self.data[offset as usize..offset as usize + out.len()]);
            Ok(())
        }
    }

    fn fixture(fail: [bool; 2]) -> (VerifiedPair, Arc<Vec<u8>>, [Arc<Mem>; 2]) {
        let data = Arc::new((0..65536).map(|i| (i * 13 + i / 1024) as u8).collect::<Vec<_>>());
        let sources = fail.map(|f| Arc::new(Mem { data: data.clone(), fail: f, calls: AtomicUsize::new(0) }));
        // Synthetic fixture: both replicas share the same immutable bytes.
        let pair = VerifiedPair::from_verified_digests(
            sources[0].clone(), sources[1].clone(), data.len() as u64, data.len() as u64, [1; 32], [1; 32]
        ).unwrap();
        (pair, data, sources)
    }

    fn cfg() -> Config {
        Config { workers: [2, 2], chunk_bytes: 1024, queue_depth: 8 }
    }

    #[test]
    fn concurrent_reads_preserve_offsets_and_use_both_lanes() {
        let (pair, data, sources) = fixture([false, false]);
        let reader = Reader::new(pair, cfg()).unwrap();
        thread::scope(|scope| {
            for k in 0..4 {
                let r = &reader;
                let d = &data;
                scope.spawn(move || {
                    let mut out = vec![0; 8192];
                    let off = k * 8192;
                    r.read_exact_at(off as u64, &mut out).unwrap();
                    assert_eq!(&out, &d[off..off+8192]);
                });
            }
        });
        let s = reader.stats();
        assert_eq!(s.completed_bytes.iter().sum::<u64>(), 32768);
        assert!(s.completed_bytes.iter().all(|&b| b > 0));
        assert_eq!(s.retries, 0);
        assert_eq!(sources.iter().map(|s| s.calls.load(Ordering::Relaxed)).sum::<usize>(), 32);
        assert!(s.peak_active.iter().all(|&n| n <= 2));
    }

    #[test]
    fn failed_lane_retries_exact_range() {
        let (pair, data, _) = fixture([true, false]);
        let reader = Reader::new(pair, cfg()).unwrap();
        let mut out = vec![0; 8192];
        reader.read_exact_at(512, &mut out).unwrap();
        assert_eq!(&out, &data[512..8704]);
        let s = reader.stats();
        assert!(s.retries > 0);
        assert_eq!(s.completed_bytes, [0, 8192]);
    }

    #[test]
    fn both_lanes_fail_without_hanging() {
        let (pair, _, _) = fixture([true, true]);
        let reader = Reader::new(pair, cfg()).unwrap();
        assert!(reader.read_exact_at(0, &mut [0; 8192]).is_err());
    }

    #[test]
    fn rejects_bounds_and_mismatched_identity() {
        let (pair, _, sources) = fixture([false, false]);
        assert!(VerifiedPair::from_verified_digests(
            sources[0].clone(), sources[1].clone(), 65536, 65536, [1;32], [2;32]
        ).is_err());
        let reader = Reader::new(pair, cfg()).unwrap();
        assert!(reader.read_exact_at(65535, &mut [0;2]).is_err());
        assert!(reader.read_exact_at(u64::MAX, &mut [0;2]).is_err());
        assert!(reader.read_exact_at(65536, &mut []).is_ok());
        assert_eq!(reader.stats().completed_reads, [0,0]);
    }

    #[test]
    fn one_large_request_uses_both_lanes() {
        let (pair, data, _) = fixture([false, false]);
        let reader = Reader::new(pair, cfg()).unwrap();
        let mut out = vec![0; 32768];
        reader.read_exact_at(0, &mut out).unwrap();
        assert_eq!(&out, &data[..32768]);
        assert!(reader.stats().completed_bytes.iter().all(|&b| b > 0));
    }
}
