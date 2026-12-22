#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Job {
    pub volume: u16,
    pub offset: u64,
    pub bytes: u32,
}

impl Job {
    pub fn end(&self) -> Option<u64> {
        self.offset.checked_add(u64::from(self.bytes))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Batch {
    pub first: usize,
    pub count: usize,
    pub bytes: u32,
}

pub struct FreeQueue<'a> {
    jobs: &'a [Job],
    order: &'a [usize],
    taken: &'a mut [bool],
    cursor: usize,
}

impl<'a> FreeQueue<'a> {
    pub fn new(
        jobs: &'a [Job],
        order: &'a [usize],
        taken: &'a mut [bool],
    ) -> Option<Self> {
        if jobs.len() != order.len()
            || jobs.len() != taken.len()
            || jobs.iter().any(|j| j.bytes == 0 || j.end().is_none())
        {
            return None;
        }

        taken.fill(false);

        for &id in order {
            if id >= jobs.len() || taken[id] {
                taken.fill(false);
                return None;
            }
            taken[id] = true;
        }

        taken.fill(false);

        Some(Self {
            jobs,
            order,
            taken,
            cursor: 0,
        })
    }

    fn next(&mut self) -> Option<usize> {
        while self.cursor < self.order.len() {
            let id = self.order[self.cursor];
            self.cursor += 1;

            if !self.taken[id] {
                self.taken[id] = true;
                return Some(id);
            }
        }

        None
    }

    pub fn take_lan(&mut self) -> Option<Batch> {
        let first = self.next()?;

        Some(Batch {
            first,
            count: 1,
            bytes: self.jobs[first].bytes,
        })
    }

    pub fn take_usb(&mut self, limit: u32) -> Option<Batch> {
        let first = self.next()?;
        let initial = self.jobs[first];

        let mut batch = Batch {
            first,
            count: 1,
            bytes: initial.bytes,
        };

        let mut end = initial.end()?;

        while first + batch.count < self.jobs.len() {
            let id = first + batch.count;

            if self.taken[id] {
                break;
            }

            let next = self.jobs[id];

            if next.volume != initial.volume || next.offset != end {
                break;
            }

            let Some(total) = batch.bytes.checked_add(next.bytes) else {
                break;
            };

            if total > limit {
                break;
            }

            let Some(next_end) = next.end() else {
                break;
            };

            self.taken[id] = true;
            batch.count += 1;
            batch.bytes = total;
            end = next_end;
        }

        Some(batch)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    const MIB: u32 = 1024 * 1024;

    fn jobs(count: usize) -> Vec<Job> {
        (0..count)
            .map(|i| Job {
                volume: 0,
                offset: i as u64 * u64::from(MIB),
                bytes: MIB,
            })
            .collect()
    }

    #[test]
    fn usb_merges_contiguous_jobs() {
        let jobs = jobs(16);
        let order: Vec<_> = (0..16).collect();
        let mut taken = vec![false; 16];

        let mut q =
            FreeQueue::new(&jobs, &order, &mut taken).unwrap();

        let b = q.take_usb(8 * MIB).unwrap();

        assert_eq!(b.first, 0);
        assert_eq!(b.count, 8);
        assert_eq!(b.bytes, 8 * MIB);
        assert_eq!(q.take_lan().unwrap().first, 8);
    }

    #[test]
    fn usb_does_not_cross_volume() {
        let mut jobs = jobs(4);
        jobs[2].volume = 1;

        let mut taken = [false; 4];
        let mut q =
            FreeQueue::new(&jobs, &[0, 1, 2, 3], &mut taken)
                .unwrap();

        assert_eq!(q.take_usb(8 * MIB).unwrap().count, 2);
    }

    #[test]
    fn usb_does_not_cross_gap() {
        let mut jobs = jobs(4);
        jobs[2].offset += 64;

        let mut taken = [false; 4];
        let mut q =
            FreeQueue::new(&jobs, &[0, 1, 2, 3], &mut taken)
                .unwrap();

        assert_eq!(q.take_usb(8 * MIB).unwrap().count, 2);
    }

    #[test]
    fn usb_does_not_steal_reserved_job() {
        let jobs = jobs(4);
        let mut taken = [false; 4];

        let mut q =
            FreeQueue::new(&jobs, &[1, 0, 2, 3], &mut taken)
                .unwrap();

        assert_eq!(q.take_lan().unwrap().first, 1);
        assert_eq!(q.take_usb(8 * MIB).unwrap().count, 1);
    }

    #[test]
    fn duplicate_order_rejected() {
        let jobs = jobs(2);
        let mut taken = [false; 2];

        assert!(
            FreeQueue::new(&jobs, &[0, 0], &mut taken)
                .is_none()
        );
    }

    #[test]
    fn five_readers_complete_every_job_once() {
        const N: usize = 100_000;

        let jobs = jobs(N);
        let order: Vec<_> = (0..N).rev().collect();
        let mut taken = vec![false; N];

        let q = Mutex::new(
            FreeQueue::new(&jobs, &order, &mut taken).unwrap()
        );

        let seen: Vec<_> = (0..N)
            .map(|_| std::sync::atomic::AtomicU32::new(0))
            .collect();

        use std::sync::atomic::Ordering;

        std::thread::scope(|scope| {
            for lane in 0..5 {
                let q = &q;
                let seen = &seen;

                scope.spawn(move || {
                    loop {
                        let batch = {
                            let mut queue = q.lock().unwrap();

                            if lane == 0 {
                                queue.take_usb(8 * MIB)
                            } else {
                                queue.take_lan()
                            }
                        };

                        let Some(batch) = batch else {
                            break;
                        };

                        for id in batch.first
                            ..batch.first + batch.count
                        {
                            assert_eq!(
                                seen[id].fetch_add(
                                    1,
                                    Ordering::AcqRel
                                ),
                                0
                            );
                        }
                    }
                });
            }
        });

        assert!(
            seen.iter()
                .all(|v| v.load(Ordering::Acquire) == 1)
        );
    }
}
