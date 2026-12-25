// SPDX-License-Identifier: GPL-3.0-or-later

use crate::cache::{RamCache, guarded_budget};
use crate::platform::memory_info;

use std::io;
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

pub const GUARD_INTERVAL: Duration = Duration::from_secs(2);

#[derive(Debug, Clone, Copy)]
pub struct GuardSettings {
    pub enabled: bool,
    pub configured: u64,
    pub reserve: u64,
}

struct State {
    settings: GuardSettings,
    stopping: bool,
}

pub struct MemoryGuard {
    state: Arc<(Mutex<State>, Condvar)>,
    worker: Option<JoinHandle<()>>,
}

fn apply(cache: &RamCache, settings: GuardSettings, memory: Option<(u64, u64)>) -> u64 {
    let stats = cache.stats();

    let target = if settings.enabled {
        guarded_budget(
            settings.configured,
            stats.budget,
            stats.used,
            settings.reserve,
            memory,
        )
    } else {
        settings.configured
    };

    if target != stats.budget {
        cache.set_budget(target);
    }

    target
}

impl MemoryGuard {
    pub fn start(cache: Arc<RamCache>, settings: GuardSettings) -> io::Result<Self> {
        let state = Arc::new((
            Mutex::new(State {
                settings,
                stopping: false,
            }),
            Condvar::new(),
        ));

        let shared = Arc::clone(&state);

        let worker = thread::Builder::new()
            .name("monkey-memory-guard".into())
            .spawn(move || {
                let (lock, wake) = &*shared;
                let mut state = lock.lock().unwrap();

                loop {
                    if state.stopping {
                        break;
                    }

                    let memory = if state.settings.enabled {
                        memory_info()
                    } else {
                        None
                    };

                    apply(&cache, state.settings, memory);

                    let result = wake.wait_timeout(state, GUARD_INTERVAL).unwrap();

                    state = result.0;
                }
            })?;

        Ok(Self {
            state,
            worker: Some(worker),
        })
    }

    pub fn configure(&self, settings: GuardSettings) {
        let (lock, wake) = &*self.state;

        lock.lock().unwrap().settings = settings;

        wake.notify_one();
    }

    pub fn settings(&self) -> GuardSettings {
        self.state.0.lock().unwrap().settings
    }

    pub fn shutdown(&mut self) -> thread::Result<()> {
        {
            let (lock, wake) = &*self.state;

            lock.lock().unwrap().stopping = true;

            wake.notify_one();
        }

        if let Some(worker) = self.worker.take() {
            worker.join()?;
        }

        Ok(())
    }
}

impl Drop for MemoryGuard {
    fn drop(&mut self) {
        let _ = self.shutdown();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MIB: u64 = 1024 * 1024;

    fn settings(enabled: bool) -> GuardSettings {
        GuardSettings {
            enabled,
            configured: 1024 * MIB,
            reserve: 512 * MIB,
        }
    }

    #[test]
    fn memory_pressure_reduces_budget() {
        let cache = RamCache::new(1024 * MIB);

        let target = apply(&cache, settings(true), Some((8192 * MIB, 128 * MIB)));

        assert!(target < 1024 * MIB);
        assert_eq!(cache.stats().budget, target);
    }

    #[test]
    fn growth_is_bounded() {
        let cache = RamCache::new(128 * MIB);

        let target = apply(&cache, settings(true), Some((8192 * MIB, 4096 * MIB)));

        assert!(target > 128 * MIB);
        assert!(target <= 192 * MIB);
    }

    #[test]
    fn missing_memory_information_never_grows() {
        let cache = RamCache::new(128 * MIB);

        let target = apply(&cache, settings(true), None);

        assert_eq!(target, 128 * MIB);
    }

    #[test]
    fn disabled_guard_uses_configured_budget() {
        let cache = RamCache::new(128 * MIB);

        let target = apply(&cache, settings(false), None);

        assert_eq!(target, 1024 * MIB);
        assert_eq!(cache.stats().budget, target);
    }

    #[test]
    fn live_configuration_and_shutdown() {
        let cache = Arc::new(RamCache::new(128 * MIB));

        let mut guard = MemoryGuard::start(Arc::clone(&cache), settings(false)).unwrap();

        guard.configure(GuardSettings {
            enabled: false,
            configured: 256 * MIB,
            reserve: 512 * MIB,
        });

        let deadline = std::time::Instant::now() + Duration::from_secs(5);

        while cache.stats().budget != 256 * MIB {
            assert!(std::time::Instant::now() < deadline);

            thread::sleep(Duration::from_millis(5));
        }

        guard.shutdown().unwrap();
    }
}
