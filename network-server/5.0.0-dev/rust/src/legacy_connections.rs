// SPDX-License-Identifier: GPL-3.0-or-later

use std::sync::{Arc, Mutex};

#[derive(Debug, Clone, Copy, Default)]
pub struct LegacyStats {
    pub active: u32,
    pub limit: u32,
    pub accepted: u64,
    pub rejected: u64,
}

pub struct LegacyConnections {
    state: Mutex<LegacyStats>,
}

pub struct LegacyPermit {
    owner: Arc<LegacyConnections>,
}

impl LegacyConnections {
    pub fn new(limit: u32) -> Arc<Self> {
        Arc::new(Self {
            state: Mutex::new(LegacyStats {
                limit: limit.clamp(1, 32),
                ..LegacyStats::default()
            }),
        })
    }

    pub fn accept(self: &Arc<Self>) -> Option<LegacyPermit> {
        let mut state = self.state.lock().unwrap();

        if state.active >= state.limit {
            state.rejected += 1;
            return None;
        }

        state.active += 1;
        state.accepted += 1;

        Some(LegacyPermit {
            owner: Arc::clone(self),
        })
    }

    pub fn configure(&self, limit: u32) {
        self.state.lock().unwrap().limit = limit.clamp(1, 32);
    }

    pub fn stats(&self) -> LegacyStats {
        *self.state.lock().unwrap()
    }
}

impl Drop for LegacyPermit {
    fn drop(&mut self) {
        self.owner.state.lock().unwrap().active -= 1;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn legacy_four_connections() {
        let m = LegacyConnections::new(4);

        let permits: Vec<_> = (0..4).map(|_| m.accept().unwrap()).collect();

        assert!(m.accept().is_none());
        assert_eq!(m.stats().active, 4);

        drop(permits);

        assert_eq!(m.stats().active, 0);
        assert!(m.accept().is_some());
    }

    #[test]
    fn lowering_limit_preserves_connections() {
        let m = LegacyConnections::new(4);

        let permits: Vec<_> = (0..4).map(|_| m.accept().unwrap()).collect();

        m.configure(2);

        assert_eq!(m.stats().active, 4);
        assert!(m.accept().is_none());

        drop(permits);

        assert!(m.accept().is_some());
    }

    #[test]
    fn concurrent_admission() {
        let m = LegacyConnections::new(4);

        std::thread::scope(|scope| {
            let workers: Vec<_> = (0..32)
                .map(|_| {
                    let m = Arc::clone(&m);
                    scope.spawn(move || m.accept())
                })
                .collect();

            let permits: Vec<_> = workers
                .into_iter()
                .filter_map(|w| w.join().unwrap())
                .collect();

            assert_eq!(permits.len(), 4);
            assert_eq!(m.stats().active, 4);
        });

        assert_eq!(m.stats().active, 0);
    }
}
