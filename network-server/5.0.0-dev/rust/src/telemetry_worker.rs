// SPDX-License-Identifier: GPL-3.0-or-later

use crate::telemetry_queue::TelemetryReceiver;

use std::io;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::RecvTimeoutError;
use std::thread::{self, JoinHandle};
use std::time::Duration;

pub const WORKER_WAIT: Duration = Duration::from_millis(50);

#[derive(Debug, Clone, Copy, Default)]
pub struct WorkerStats {
    pub running: bool,
    pub processed: u64,
    pub failed: u64,
    pub processed_bytes: u64,
}

#[derive(Default)]
struct State {
    stopping: AtomicBool,
    running: AtomicBool,
    processed: AtomicU64,
    failed: AtomicU64,
    processed_bytes: AtomicU64,
}

struct RunningGuard(Arc<State>);

impl Drop for RunningGuard {
    fn drop(&mut self) {
        self.0.running.store(false, Ordering::Release);
    }
}

pub struct TelemetryWorker {
    state: Arc<State>,
    thread: Option<JoinHandle<()>>,
}

impl TelemetryWorker {
    pub fn start<F>(receiver: TelemetryReceiver, mut process: F) -> io::Result<Self>
    where
        F: FnMut(&[u8]) -> io::Result<()> + Send + 'static,
    {
        let state = Arc::new(State::default());

        state.running.store(true, Ordering::Release);

        let worker_state = Arc::clone(&state);

        let thread = thread::Builder::new()
            .name("monkey-telemetry-worker".into())
            .spawn(move || {
                let _guard = RunningGuard(Arc::clone(&worker_state));

                while !worker_state.stopping.load(Ordering::Acquire) {
                    let payload = match receiver.receive_timeout(WORKER_WAIT) {
                        Ok(payload) => payload,

                        Err(RecvTimeoutError::Timeout) => continue,

                        Err(RecvTimeoutError::Disconnected) => break,
                    };

                    if worker_state.stopping.load(Ordering::Acquire) {
                        break;
                    }

                    match process(&payload) {
                        Ok(()) => {
                            worker_state
                                .processed_bytes
                                .fetch_add(payload.len() as u64, Ordering::Relaxed);

                            worker_state.processed.fetch_add(1, Ordering::Relaxed);
                        }

                        Err(_) => {
                            worker_state.failed.fetch_add(1, Ordering::Relaxed);
                        }
                    }
                }
            })?;

        Ok(Self {
            state,
            thread: Some(thread),
        })
    }

    pub fn stats(&self) -> WorkerStats {
        WorkerStats {
            running: self.state.running.load(Ordering::Acquire),

            processed: self.state.processed.load(Ordering::Relaxed),

            failed: self.state.failed.load(Ordering::Relaxed),

            processed_bytes: self.state.processed_bytes.load(Ordering::Relaxed),
        }
    }

    pub fn request_stop(&self) {
        self.state.stopping.store(true, Ordering::Release);
    }

    pub fn stop(&mut self) -> io::Result<()> {
        self.request_stop();

        if let Some(thread) = self.thread.take() {
            thread
                .join()
                .map_err(|_| io::Error::other("Telemetry worker panicked"))?;
        }

        Ok(())
    }
}

impl Drop for TelemetryWorker {
    fn drop(&mut self) {
        let _ = self.stop();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::telemetry_queue::{SubmitResult, channel};

    use std::sync::{Mutex, mpsc};
    use std::time::Instant;

    fn wait_until(condition: impl Fn() -> bool) {
        let deadline = Instant::now() + Duration::from_secs(5);

        while !condition() {
            assert!(Instant::now() < deadline, "Worker test timed out");

            thread::sleep(Duration::from_millis(1));
        }
    }

    #[test]
    fn processes_payloads_in_order() {
        let (tx, rx) = channel(8);

        let received = Arc::new(Mutex::new(Vec::new()));

        let output = Arc::clone(&received);

        let mut worker = TelemetryWorker::start(rx, move |payload| {
            output.lock().unwrap().push(payload.to_vec());

            Ok(())
        })
        .unwrap();

        assert_eq!(tx.submit(vec![1, 2]), SubmitResult::Accepted);

        assert_eq!(tx.submit(vec![3, 4, 5]), SubmitResult::Accepted);

        wait_until(|| worker.stats().processed == 2);

        worker.stop().unwrap();

        assert_eq!(*received.lock().unwrap(), vec![vec![1, 2], vec![3, 4, 5]]);

        assert_eq!(worker.stats().processed_bytes, 5);
    }

    #[test]
    fn processing_error_does_not_stop_worker() {
        let (tx, rx) = channel(8);

        let mut worker = TelemetryWorker::start(rx, |payload| {
            if payload[0] == 0 {
                Err(io::Error::other("Fixture error"))
            } else {
                Ok(())
            }
        })
        .unwrap();

        assert_eq!(tx.submit(vec![0]), SubmitResult::Accepted);

        assert_eq!(tx.submit(vec![1]), SubmitResult::Accepted);

        wait_until(|| {
            let stats = worker.stats();

            stats.failed == 1 && stats.processed == 1
        });

        assert!(worker.stats().running);

        worker.stop().unwrap();

        assert_eq!(worker.stats().processed_bytes, 1);
    }

    #[test]
    fn idle_worker_stops() {
        let (_tx, rx) = channel(8);

        let mut worker = TelemetryWorker::start(rx, |_| Ok(())).unwrap();

        worker.stop().unwrap();

        assert!(!worker.stats().running);
        assert_eq!(worker.stats().processed, 0);
    }

    #[test]
    fn disconnected_queue_stops_worker() {
        let (tx, rx) = channel(8);

        let mut worker = TelemetryWorker::start(rx, |_| Ok(())).unwrap();

        drop(tx);

        wait_until(|| !worker.stats().running);

        worker.stop().unwrap();
    }

    #[test]
    fn stop_is_idempotent() {
        let (_tx, rx) = channel(8);

        let mut worker = TelemetryWorker::start(rx, |_| Ok(())).unwrap();

        worker.stop().unwrap();
        worker.stop().unwrap();

        assert!(!worker.stats().running);
    }

    #[test]
    fn drop_closes_receiver() {
        let (tx, rx) = channel(8);

        let worker = TelemetryWorker::start(rx, |_| Ok(())).unwrap();

        drop(worker);

        assert_eq!(tx.submit(vec![1]), SubmitResult::Closed);
    }

    #[test]
    fn slow_processing_does_not_wait_for_queue_space() {
        let (tx, rx) = channel(1);

        let (entered_tx, entered_rx) = mpsc::channel();

        let (release_tx, release_rx) = mpsc::channel();

        let mut worker = TelemetryWorker::start(rx, move |_| {
            entered_tx.send(()).unwrap();

            release_rx
                .recv_timeout(Duration::from_secs(5))
                .map_err(io::Error::other)?;

            Ok(())
        })
        .unwrap();

        assert_eq!(tx.submit(vec![1]), SubmitResult::Accepted);

        entered_rx.recv_timeout(Duration::from_secs(5)).unwrap();

        let second = tx.submit(vec![2]);
        let third = tx.submit(vec![3]);

        worker.request_stop();

        release_tx.send(()).unwrap();

        worker.stop().unwrap();

        assert_eq!(second, SubmitResult::Accepted);

        assert_eq!(third, SubmitResult::Full);

        assert_eq!(worker.stats().processed, 1);
    }

    #[test]
    fn worker_panic_is_reported() {
        let (tx, rx) = channel(1);

        let mut worker = TelemetryWorker::start(rx, |_| panic!("Fixture panic")).unwrap();

        assert_eq!(tx.submit(vec![1]), SubmitResult::Accepted);

        wait_until(|| !worker.stats().running);

        assert!(worker.stop().is_err());

        assert_eq!(tx.submit(vec![2]), SubmitResult::Closed);
    }
}
