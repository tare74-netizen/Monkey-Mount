// SPDX-License-Identifier: GPL-3.0-or-later

use crate::cache::CacheKey;
use std::collections::HashMap;
use std::hash::{Hash, Hasher};
use std::io;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};

const SHARDS: usize = 32;

type Data = Arc<[u8]>;
type FlightMap = HashMap<CacheKey, Arc<Flight>>;

#[derive(Clone)]
enum Outcome {
    Pending,
    Ready(Data),
    Failed(io::ErrorKind, String),
}

struct Flight {
    outcome: Mutex<Outcome>,
    ready: Condvar,
    speculative: bool,
}

#[derive(Debug, Clone, Copy, Default)]
pub struct SharedStats {
    pub leaders: u64,
    pub joined: u64,
    pub late_prefetch: u64,
    pub skipped: u64,
    pub retries: u64,
}

pub struct SharedReads {
    shards: [Mutex<FlightMap>; SHARDS],
    leaders: AtomicU64,
    joined: AtomicU64,
    late_prefetch: AtomicU64,
    skipped: AtomicU64,
    retries: AtomicU64,
}

struct Leader<'a> {
    owner: &'a SharedReads,
    key: &'a CacheKey,
    flight: Arc<Flight>,
    finished: bool,
}

impl Leader<'_> {
    fn publish(&mut self, outcome: Outcome) {
        {
            let mut state = self.flight.outcome.lock().unwrap();
            *state = outcome;
        }

        self.flight.ready.notify_all();

        let mut map = self.owner.shard(self.key).lock().unwrap();

        if map
            .get(self.key)
            .is_some_and(|f| Arc::ptr_eq(f, &self.flight))
        {
            map.remove(self.key);
        }

        self.finished = true;
    }
}

impl Drop for Leader<'_> {
    fn drop(&mut self) {
        if !self.finished {
            self.publish(Outcome::Failed(
                io::ErrorKind::Other,
                "Shared read abandoned".into(),
            ));
        }
    }
}

impl Default for SharedReads {
    fn default() -> Self {
        Self::new()
    }
}

impl SharedReads {
    pub fn new() -> Self {
        Self {
            shards: std::array::from_fn(|_| Mutex::new(HashMap::new())),
            leaders: AtomicU64::new(0),
            joined: AtomicU64::new(0),
            late_prefetch: AtomicU64::new(0),
            skipped: AtomicU64::new(0),
            retries: AtomicU64::new(0),
        }
    }

    fn shard(&self, key: &CacheKey) -> &Mutex<FlightMap> {
        let mut h = std::collections::hash_map::DefaultHasher::new();

        key.hash(&mut h);

        &self.shards[h.finish() as usize % SHARDS]
    }

    pub fn run<F>(&self, key: &CacheKey, speculative: bool, mut load: F) -> io::Result<Option<Data>>
    where
        F: FnMut() -> io::Result<Data>,
    {
        let mut retried = false;

        loop {
            let (flight, leader) = {
                let mut map = self.shard(key).lock().unwrap();

                if let Some(flight) = map.get(key) {
                    if speculative {
                        self.skipped.fetch_add(1, Ordering::Relaxed);

                        return Ok(None);
                    }

                    self.joined.fetch_add(1, Ordering::Relaxed);

                    if flight.speculative {
                        self.late_prefetch.fetch_add(1, Ordering::Relaxed);
                    }

                    (Arc::clone(flight), false)
                } else {
                    let flight = Arc::new(Flight {
                        outcome: Mutex::new(Outcome::Pending),
                        ready: Condvar::new(),
                        speculative,
                    });

                    map.insert(key.clone(), Arc::clone(&flight));

                    self.leaders.fetch_add(1, Ordering::Relaxed);

                    (flight, true)
                }
            };

            if leader {
                let mut guard = Leader {
                    owner: self,
                    key,
                    flight,
                    finished: false,
                };

                let result = load();

                let outcome = match &result {
                    Ok(data) => Outcome::Ready(Arc::clone(data)),
                    Err(e) => Outcome::Failed(e.kind(), e.to_string()),
                };

                guard.publish(outcome);

                return result.map(Some);
            }

            let outcome = {
                let mut state = flight.outcome.lock().unwrap();

                while matches!(*state, Outcome::Pending) {
                    state = flight.ready.wait(state).unwrap();
                }

                state.clone()
            };

            match outcome {
                Outcome::Ready(data) => {
                    return Ok(Some(data));
                }

                Outcome::Failed(kind, message) => {
                    if flight.speculative && !retried {
                        retried = true;

                        {
                            let mut map = self.shard(key).lock().unwrap();

                            if map.get(key).is_some_and(|f| Arc::ptr_eq(f, &flight)) {
                                map.remove(key);
                            }
                        }

                        self.retries.fetch_add(1, Ordering::Relaxed);

                        continue;
                    }

                    return Err(io::Error::new(kind, message));
                }

                Outcome::Pending => unreachable!(),
            }
        }
    }

    pub fn stats(&self) -> SharedStats {
        SharedStats {
            leaders: self.leaders.load(Ordering::Relaxed),
            joined: self.joined.load(Ordering::Relaxed),
            late_prefetch: self.late_prefetch.load(Ordering::Relaxed),
            skipped: self.skipped.load(Ordering::Relaxed),
            retries: self.retries.load(Ordering::Relaxed),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;
    use std::time::{Duration, Instant};

    fn key() -> CacheKey {
        CacheKey {
            revision: "fixture".into(),
            offset: 0,
        }
    }

    fn data() -> Data {
        vec![1u8, 2, 3, 4].into()
    }

    fn wait_joined(s: &SharedReads, count: u64) {
        let deadline = Instant::now() + Duration::from_secs(5);

        while s.stats().joined < count {
            assert!(Instant::now() < deadline);
            std::thread::yield_now();
        }
    }

    #[test]
    fn four_readers_one_load() {
        let s = SharedReads::new();
        let k = key();
        let loads = AtomicU64::new(0);

        let (started_tx, started_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();

        std::thread::scope(|scope| {
            let leader = scope.spawn({
                let s = &s;
                let k = &k;
                let loads = &loads;
                move || {
                    s.run(&k, false, || {
                        loads.fetch_add(1, Ordering::Relaxed);
                        started_tx.send(()).unwrap();

                        release_rx.recv_timeout(Duration::from_secs(5)).unwrap();

                        Ok(data())
                    })
                    .unwrap()
                    .unwrap()
                }
            });

            started_rx.recv_timeout(Duration::from_secs(5)).unwrap();

            let mut followers = Vec::new();

            for _ in 0..3 {
                followers.push(scope.spawn(|| {
                    s.run(&k, false, || {
                        loads.fetch_add(1, Ordering::Relaxed);

                        Ok(data())
                    })
                    .unwrap()
                    .unwrap()
                }));
            }

            wait_joined(&s, 3);
            release_tx.send(()).unwrap();

            let first = leader.join().unwrap();

            for follower in followers {
                let result = follower.join().unwrap();
                assert!(Arc::ptr_eq(&first, &result));
            }
        });

        assert_eq!(loads.load(Ordering::Relaxed), 1);
        assert_eq!(s.stats().joined, 3);
        assert_eq!(s.stats().late_prefetch, 0);
    }

    #[test]
    fn speculative_never_waits() {
        let s = SharedReads::new();
        let k = key();

        s.run(&k, false, || {
            let result = s
                .run(&k, true, || {
                    panic!("Duplicate speculative load");
                })
                .unwrap();

            assert!(result.is_none());

            Ok(data())
        })
        .unwrap();

        assert_eq!(s.stats().skipped, 1);
    }

    #[test]
    fn failed_load_can_be_restarted() {
        let s = SharedReads::new();
        let k = key();

        assert!(
            s.run(&k, false, || { Err(io::Error::other("fixture failure")) })
                .is_err()
        );

        assert!(s.run(&k, false, || { Ok(data()) }).unwrap().is_some());
    }

    #[test]
    fn demand_retries_failed_speculative() {
        let s = SharedReads::new();
        let k = key();

        let (started_tx, started_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();

        std::thread::scope(|scope| {
            let leader = scope.spawn({
                let s = &s;
                let k = &k;
                move || {
                    s.run(&k, true, || {
                        started_tx.send(()).unwrap();

                        release_rx.recv_timeout(Duration::from_secs(5)).unwrap();

                        Err(io::Error::other("prefetch failed"))
                    })
                }
            });

            started_rx.recv_timeout(Duration::from_secs(5)).unwrap();

            let demand = scope.spawn(|| s.run(&k, false, || Ok(data())).unwrap().unwrap());

            wait_joined(&s, 1);
            release_tx.send(()).unwrap();

            assert!(leader.join().unwrap().is_err());
            assert_eq!(&*demand.join().unwrap(), &[1, 2, 3, 4]);
        });

        assert_eq!(s.stats().retries, 1);
        assert_eq!(s.stats().late_prefetch, 1);
    }
}
