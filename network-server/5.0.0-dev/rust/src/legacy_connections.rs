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

#[cfg(test)]
mod runtime_limit_tests {
    use super::*;

    #[test]
    fn lowering_limit_preserves_existing_connections() {
        let connections = LegacyConnections::new(4);

        let a = connections.accept().unwrap();
        let b = connections.accept().unwrap();
        let c = connections.accept().unwrap();
        let d = connections.accept().unwrap();

        connections.configure(2);

        assert_eq!(connections.stats().limit, 2);
        assert_eq!(connections.stats().active, 4);
        assert!(connections.accept().is_none());

        drop(a);
        drop(b);

        assert_eq!(connections.stats().active, 2);
        assert!(connections.accept().is_none());

        drop(c);

        let e = connections.accept().unwrap();

        assert_eq!(connections.stats().active, 2);

        drop(d);
        drop(e);

        assert_eq!(connections.stats().active, 0);
    }

    #[test]
    fn raising_limit_allows_new_connections() {
        let connections = LegacyConnections::new(1);

        let a = connections.accept().unwrap();

        assert!(connections.accept().is_none());

        connections.configure(3);

        let b = connections.accept().unwrap();
        let c = connections.accept().unwrap();

        assert_eq!(connections.stats().active, 3);
        assert_eq!(connections.stats().limit, 3);
        assert!(connections.accept().is_none());

        drop(a);
        drop(b);
        drop(c);

        assert_eq!(connections.stats().active, 0);
    }

    #[test]
    fn management_handle_shares_existing_controller() {
        let connections = LegacyConnections::new(4);
        let management = Arc::clone(&connections);

        let permit = connections.accept().unwrap();

        management.configure(8);

        assert_eq!(connections.stats().limit, 8);
        assert_eq!(management.stats().active, 1);

        drop(permit);

        assert_eq!(management.stats().active, 0);
    }

    #[test]
    fn runtime_configuration_preserves_counters() {
        let connections = LegacyConnections::new(1);

        let permit = connections.accept().unwrap();

        assert!(connections.accept().is_none());

        let before = connections.stats();

        connections.configure(8);

        let after = connections.stats();

        assert_eq!(after.accepted, before.accepted);
        assert_eq!(after.rejected, before.rejected);
        assert_eq!(after.active, before.active);
        assert_eq!(after.limit, 8);

        drop(permit);
    }
}
