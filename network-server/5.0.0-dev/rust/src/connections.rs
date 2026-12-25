// SPDX-License-Identifier: GPL-3.0-or-later

use crate::protocol::Request;
use std::sync::{Arc, Mutex};

pub const DEFAULT_CONTROL_LIMIT: u32 = 2;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Channel {
    Pending,
    Data,
    Control,
}

#[derive(Debug, Clone, Copy, Default)]
pub struct ConnectionStats {
    pub pending: u32,
    pub data: u32,
    pub control: u32,
    pub rejected: u64,
    pub accepted: u64,
    pub data_limit: u32,
    pub control_limit: u32,
}

pub struct ConnectionManager {
    state: Mutex<ConnectionStats>,
}

pub struct ConnectionPermit {
    manager: Arc<ConnectionManager>,
    channel: Channel,
}

impl ConnectionManager {
    pub fn new(data_limit: u32, control_limit: u32) -> Arc<Self> {
        Arc::new(Self {
            state: Mutex::new(ConnectionStats {
                data_limit: data_limit.clamp(1, 32),
                control_limit: control_limit.clamp(1, 8),
                ..ConnectionStats::default()
            }),
        })
    }

    pub fn accept(self: &Arc<Self>) -> Option<ConnectionPermit> {
        let mut s = self.state.lock().unwrap();

        let total = s.pending + s.data + s.control;
        let limit = s.data_limit + s.control_limit;

        if total >= limit {
            s.rejected += 1;
            return None;
        }

        s.pending += 1;
        s.accepted += 1;

        Some(ConnectionPermit {
            manager: Arc::clone(self),
            channel: Channel::Pending,
        })
    }

    pub fn configure(&self, data_limit: u32, control_limit: u32) {
        let mut s = self.state.lock().unwrap();

        s.data_limit = data_limit.clamp(1, 32);
        s.control_limit = control_limit.clamp(1, 8);
    }

    pub fn stats(&self) -> ConnectionStats {
        *self.state.lock().unwrap()
    }
}

impl ConnectionPermit {
    pub fn channel(&self) -> Channel {
        self.channel
    }

    pub fn authorize(&mut self, request: &Request) -> bool {
        let target = if request.is_control() {
            Channel::Control
        } else {
            Channel::Data
        };

        // Legacy data connections may also carry control
        // requests without changing their connection class.
        if self.channel == Channel::Data {
            return true;
        }

        if self.channel == target {
            return true;
        }

        let mut s = self.manager.state.lock().unwrap();

        match target {
            Channel::Data => {
                if s.data >= s.data_limit {
                    s.rejected += 1;
                    return false;
                }
            }

            Channel::Control => {
                if s.control >= s.control_limit {
                    s.rejected += 1;
                    return false;
                }
            }

            Channel::Pending => unreachable!(),
        }

        match self.channel {
            Channel::Pending => s.pending -= 1,
            Channel::Data => s.data -= 1,
            Channel::Control => s.control -= 1,
        }

        match target {
            Channel::Data => s.data += 1,
            Channel::Control => s.control += 1,
            Channel::Pending => unreachable!(),
        }

        self.channel = target;

        true
    }
}

impl Drop for ConnectionPermit {
    fn drop(&mut self) {
        let mut s = self.manager.state.lock().unwrap();

        match self.channel {
            Channel::Pending => s.pending -= 1,
            Channel::Data => s.data -= 1,
            Channel::Control => s.control -= 1,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::{OP_READ, OP_SSD_PLAN, OP_TELEMETRY};

    fn request(op: u32) -> Request {
        Request {
            op,
            id: 1,
            offset: 0,
            length: 0,
            payload: Vec::new(),
        }
    }

    #[test]
    fn four_data_two_control() {
        let m = ConnectionManager::new(4, 2);
        let mut permits = Vec::new();

        for _ in 0..4 {
            let mut p = m.accept().unwrap();

            assert!(p.authorize(&request(OP_READ)));

            permits.push(p);
        }

        for _ in 0..2 {
            let mut p = m.accept().unwrap();

            assert!(p.authorize(&request(OP_TELEMETRY)));

            permits.push(p);
        }

        let s = m.stats();

        assert_eq!(s.data, 4);
        assert_eq!(s.control, 2);
        assert_eq!(s.pending, 0);
        assert!(m.accept().is_none());

        drop(permits);

        assert_eq!(m.stats().data, 0);
        assert_eq!(m.stats().control, 0);
    }

    #[test]
    fn data_cannot_consume_control_quota() {
        let m = ConnectionManager::new(1, 2);

        let mut first = m.accept().unwrap();
        assert!(first.authorize(&request(OP_READ)));

        let mut second = m.accept().unwrap();
        assert!(!second.authorize(&request(OP_READ)));

        drop(second);

        let mut control = m.accept().unwrap();

        assert!(control.authorize(&request(OP_TELEMETRY)));

        assert_eq!(m.stats().data, 1);
        assert_eq!(m.stats().control, 1);
    }

    #[test]
    fn control_cannot_consume_data_quota() {
        let m = ConnectionManager::new(2, 1);

        let mut first = m.accept().unwrap();

        assert!(first.authorize(&request(OP_TELEMETRY)));

        let mut second = m.accept().unwrap();

        assert!(!second.authorize(&request(OP_SSD_PLAN)));

        drop(second);

        let mut data = m.accept().unwrap();

        assert!(data.authorize(&request(OP_READ)));
    }

    #[test]
    fn legacy_mixed_connection() {
        let m = ConnectionManager::new(4, 2);
        let mut p = m.accept().unwrap();

        assert!(p.authorize(&request(OP_READ)));
        assert!(p.authorize(&request(OP_TELEMETRY)));
        assert!(p.authorize(&request(OP_SSD_PLAN)));
        assert!(p.authorize(&request(OP_READ)));

        assert_eq!(p.channel(), Channel::Data);
        assert_eq!(m.stats().data, 1);
        assert_eq!(m.stats().control, 0);
    }

    #[test]
    fn control_can_upgrade_to_data() {
        let m = ConnectionManager::new(4, 2);
        let mut p = m.accept().unwrap();

        assert!(p.authorize(&request(OP_TELEMETRY)));
        assert_eq!(p.channel(), Channel::Control);

        assert!(p.authorize(&request(OP_READ)));
        assert_eq!(p.channel(), Channel::Data);

        assert_eq!(m.stats().data, 1);
        assert_eq!(m.stats().control, 0);
    }

    #[test]
    fn pending_permit_released() {
        let m = ConnectionManager::new(4, 2);

        let p = m.accept().unwrap();

        assert_eq!(m.stats().pending, 1);

        drop(p);

        assert_eq!(m.stats().pending, 0);
    }

    #[test]
    fn live_limit_change() {
        let m = ConnectionManager::new(4, 2);

        let mut p = m.accept().unwrap();

        assert!(p.authorize(&request(OP_READ)));

        m.configure(1, 2);

        let mut extra = m.accept().unwrap();

        assert!(!extra.authorize(&request(OP_READ)));

        m.configure(2, 2);

        assert!(extra.authorize(&request(OP_READ)));

        assert_eq!(m.stats().data, 2);
    }

    #[test]
    fn concurrent_admission_is_bounded() {
        let m = ConnectionManager::new(4, 2);

        std::thread::scope(|scope| {
            let mut workers = Vec::new();

            for _ in 0..32 {
                let m = Arc::clone(&m);

                workers.push(scope.spawn(move || m.accept()));
            }

            let permits: Vec<_> = workers
                .into_iter()
                .filter_map(|w| w.join().unwrap())
                .collect();

            assert_eq!(permits.len(), 6);
            assert_eq!(m.stats().pending, 6);
        });

        assert_eq!(m.stats().pending, 0);
    }
}
