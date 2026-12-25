// SPDX-License-Identifier: GPL-3.0-or-later

use crate::protocol::MAX_PATH;

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, SyncSender, TryRecvError, TrySendError};

pub const DEFAULT_QUEUE_CAPACITY: usize = 1024;
pub const MAX_QUEUE_CAPACITY: usize = 4096;
pub const MAX_EVENT_BYTES: usize = MAX_PATH;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SubmitResult {
    Accepted,
    Full,
    Invalid,
    Closed,
}

#[derive(Debug, Clone, Copy, Default)]
pub struct TelemetryQueueStats {
    pub accepted: u64,
    pub dropped_full: u64,
    pub dropped_invalid: u64,
    pub dropped_closed: u64,
}

#[derive(Default)]
struct Counters {
    accepted: AtomicU64,
    dropped_full: AtomicU64,
    dropped_invalid: AtomicU64,
    dropped_closed: AtomicU64,
}

#[derive(Clone)]
pub struct TelemetrySender {
    sender: SyncSender<Vec<u8>>,
    counters: Arc<Counters>,
}

pub struct TelemetryReceiver {
    receiver: Receiver<Vec<u8>>,
}

pub fn channel(capacity: usize) -> (TelemetrySender, TelemetryReceiver) {
    let capacity = capacity.clamp(1, MAX_QUEUE_CAPACITY);

    let (sender, receiver) = mpsc::sync_channel(capacity);

    (
        TelemetrySender {
            sender,
            counters: Arc::new(Counters::default()),
        },
        TelemetryReceiver { receiver },
    )
}

impl TelemetrySender {
    pub fn submit(&self, payload: Vec<u8>) -> SubmitResult {
        if payload.is_empty() || payload.len() > MAX_EVENT_BYTES {
            self.counters
                .dropped_invalid
                .fetch_add(1, Ordering::Relaxed);

            return SubmitResult::Invalid;
        }

        // Bound retained allocation size as well as payload length.
        let payload = payload.into_boxed_slice().into_vec();

        match self.sender.try_send(payload) {
            Ok(()) => {
                self.counters.accepted.fetch_add(1, Ordering::Relaxed);

                SubmitResult::Accepted
            }

            Err(TrySendError::Full(_)) => {
                self.counters.dropped_full.fetch_add(1, Ordering::Relaxed);

                SubmitResult::Full
            }

            Err(TrySendError::Disconnected(_)) => {
                self.counters.dropped_closed.fetch_add(1, Ordering::Relaxed);

                SubmitResult::Closed
            }
        }
    }

    pub fn stats(&self) -> TelemetryQueueStats {
        TelemetryQueueStats {
            accepted: self.counters.accepted.load(Ordering::Relaxed),

            dropped_full: self.counters.dropped_full.load(Ordering::Relaxed),

            dropped_invalid: self.counters.dropped_invalid.load(Ordering::Relaxed),

            dropped_closed: self.counters.dropped_closed.load(Ordering::Relaxed),
        }
    }
}

impl TelemetryReceiver {
    pub fn receive_timeout(
        &self,
        timeout: std::time::Duration,
    ) -> Result<Vec<u8>, std::sync::mpsc::RecvTimeoutError> {
        self.receiver.recv_timeout(timeout)
    }

    pub fn try_receive(&self) -> Result<Vec<u8>, TryRecvError> {
        self.receiver.try_recv()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fifo_order() {
        let (tx, rx) = channel(4);

        assert_eq!(tx.submit(vec![1]), SubmitResult::Accepted);

        assert_eq!(tx.submit(vec![2]), SubmitResult::Accepted);

        assert_eq!(rx.try_receive().unwrap(), vec![1]);
        assert_eq!(rx.try_receive().unwrap(), vec![2]);

        assert_eq!(rx.try_receive(), Err(TryRecvError::Empty));
    }

    #[test]
    fn full_queue_drops_without_waiting() {
        let (tx, rx) = channel(1);

        assert_eq!(tx.submit(vec![1]), SubmitResult::Accepted);

        assert_eq!(tx.submit(vec![2]), SubmitResult::Full);

        assert_eq!(tx.stats().accepted, 1);
        assert_eq!(tx.stats().dropped_full, 1);

        assert_eq!(rx.try_receive().unwrap(), vec![1]);

        assert_eq!(tx.submit(vec![3]), SubmitResult::Accepted);
    }

    #[test]
    fn invalid_payloads_rejected() {
        let (tx, rx) = channel(4);

        assert_eq!(tx.submit(Vec::new()), SubmitResult::Invalid);

        assert_eq!(
            tx.submit(vec![0; MAX_EVENT_BYTES + 1]),
            SubmitResult::Invalid
        );

        assert_eq!(tx.stats().dropped_invalid, 2);

        assert_eq!(rx.try_receive(), Err(TryRecvError::Empty));

        assert_eq!(tx.submit(vec![0; MAX_EVENT_BYTES]), SubmitResult::Accepted);
    }

    #[test]
    fn closed_receiver_is_safe() {
        let (tx, rx) = channel(4);

        drop(rx);

        assert_eq!(tx.submit(vec![1]), SubmitResult::Closed);

        assert_eq!(tx.stats().dropped_closed, 1);
    }

    #[test]
    fn concurrent_producers_remain_bounded() {
        let (tx, rx) = channel(8);

        std::thread::scope(|scope| {
            for _ in 0..4 {
                let tx = tx.clone();

                scope.spawn(move || {
                    for _ in 0..100 {
                        let _ = tx.submit(vec![1]);
                    }
                });
            }
        });

        let stats = tx.stats();

        assert_eq!(stats.accepted, 8);
        assert_eq!(stats.dropped_full, 392);

        let mut received = 0;

        while rx.try_receive().is_ok() {
            received += 1;
        }

        assert_eq!(received, 8);
    }

    #[test]
    fn queue_capacity_is_bounded() {
        let (tx, _rx) = channel(usize::MAX);

        for _ in 0..MAX_QUEUE_CAPACITY {
            assert_eq!(tx.submit(vec![1]), SubmitResult::Accepted);
        }

        assert_eq!(tx.submit(vec![1]), SubmitResult::Full);

        let (tx, _rx) = channel(0);

        assert_eq!(tx.submit(vec![1]), SubmitResult::Accepted);

        assert_eq!(tx.submit(vec![2]), SubmitResult::Full);
    }
}
