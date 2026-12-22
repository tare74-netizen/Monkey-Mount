use std::sync::atomic::{AtomicUsize, Ordering};

struct FreeQueue {
    cursor: AtomicUsize,
    count: usize,
}

impl FreeQueue {
    fn new(count: usize) -> Self {
        Self {
            cursor: AtomicUsize::new(0),
            count,
        }
    }

    fn take(&self) -> Option<usize> {
        self.cursor
            .try_update(
                Ordering::AcqRel,
                Ordering::Acquire,
                |n| {
                    if n < self.count {
                        Some(n + 1)
                    } else {
                        None
                    }
                },
            )
            .ok()
    }
}

#[test]
fn empty_queue() {
    assert_eq!(FreeQueue::new(0).take(), None);
}

#[test]
fn sequential_reservation() {
    let queue = FreeQueue::new(3);
    assert_eq!(queue.take(), Some(0));
    assert_eq!(queue.take(), Some(1));
    assert_eq!(queue.take(), Some(2));
    assert_eq!(queue.take(), None);
}

#[test]
fn five_readers_no_duplicate_jobs() {
    const JOBS: usize = 100_000;

    let queue = FreeQueue::new(JOBS);
    let seen: Vec<_> = (0..JOBS)
        .map(|_| AtomicUsize::new(0))
        .collect();

    std::thread::scope(|scope| {
        for _ in 0..5 {
            scope.spawn(|| {
                while let Some(job) = queue.take() {
                    assert_eq!(
                        seen[job].fetch_add(
                            1,
                            Ordering::AcqRel
                        ),
                        0
                    );
                }
            });
        }
    });

    assert!(seen.iter().all(
        |n| n.load(Ordering::Acquire) == 1
    ));
    assert_eq!(queue.take(), None);
}
