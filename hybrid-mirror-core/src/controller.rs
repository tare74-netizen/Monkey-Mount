use crate::{
    Mirror, Range,
    policy::{Settings, Space, Mode},
    reader::{Reader, Source, Stats},
};

use std::{
    io,
    sync::{
        Arc, Mutex,
        mpsc::{self, Sender},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

const HEADROOM: u64 = 8 * 1024 * 1024;

// Network pressure hysteresis.
pub struct Pressure {
    threshold: Duration,
    slow: u32,
    fast: u32,
    active: bool,
}

impl Pressure {
    pub fn new(threshold: Duration) -> Self {
        Self {
            threshold,
            slow: 0,
            fast: 0,
            active: false,
        }
    }

    pub fn active(&self) -> bool {
        self.active
    }

    pub fn observe(&mut self, elapsed: Duration) {
        if elapsed >= self.threshold {
            self.slow = self.slow.saturating_add(1);
            self.fast = 0;

            if self.slow >= 3 {
                self.active = true;
            }
        } else {
            self.fast = self.fast.saturating_add(1);
            self.slow = 0;

            if self.fast >= 6 {
                self.active = false;
            }
        }
    }
}

fn update_capacity(
    mirror: &Mirror,
    settings: Settings,
    source_bytes: u64,
    probe: &impl Fn() -> io::Result<(u64, u64)>,
) -> io::Result<()> {
    let (free, other) = match probe() {
        Ok(v) => v,
        Err(e) => {
            mirror.set_capacity(mirror.used());
            return Err(e);
        }
    };

    let plan = settings.plan(Space {
        source_bytes,
        existing_bytes: mirror.used(),
        free_bytes: free,
        other_mirror_bytes: other,
    }).map_err(io::Error::other)?;

    mirror.set_capacity(plan.cap_bytes);

    Ok(())
}

pub struct ManagedReader {
    reader: Option<Reader>,
    mirror: Arc<Mirror>,
    pressure: Mutex<Pressure>,
    enabled: bool,
    stop: Option<Sender<()>>,
    monitor: Option<JoinHandle<()>>,
}

impl ManagedReader {
    pub fn new(
        mirror: Mirror,
        mut settings: Settings,
        probe: impl Fn() -> io::Result<(u64, u64)>
            + Send + 'static,
        interval: Duration,
        threshold: Duration,
    ) -> io::Result<Self> {
        if settings.max_percent > 100 {
            return Err(io::Error::other(
                "Invalid mirror percentage"
            ));
        }

        settings.reserve_bytes =
            settings.reserve_bytes.saturating_add(HEADROOM);

        let enabled =
            settings.enabled && settings.mode != Mode::Off;

        let source_bytes: u64 =
            mirror.ranges.iter().map(|r| r.len as u64).sum();

        mirror.set_capacity(0);

        // Serialize capacity probes so a stale monitor result cannot overwrite
        // a newer writer-side result. No probe runs on the read path.
        let probe = Arc::new(Mutex::new(probe));
        let writer_probe = probe.clone();
        let reader = Reader::new_checked(mirror, enabled, move |m| {
            let p = writer_probe.lock().unwrap();
            update_capacity(m, settings, source_bytes, &*p)
        })?;
        let shared = reader.mirror_handle();

        let (stop, monitor) = if enabled {
            {
                let p = probe.lock().unwrap();
                let _ = update_capacity(&shared, settings, source_bytes, &*p);
            }

            let (tx, rx) = mpsc::channel();
            let m = shared.clone();

            let interval =
                interval.max(Duration::from_millis(100));

            let handle = thread::Builder::new()
                .name("mirror-space-monitor".into())
                .spawn(move || {
                    while let Err(
                        mpsc::RecvTimeoutError::Timeout
                    ) = rx.recv_timeout(interval) {
                        let p = probe.lock().unwrap();
                        let _ = update_capacity(&m, settings, source_bytes, &*p);
                    }
                })?;

            (Some(tx), Some(handle))
        } else {
            (None, None)
        };

        Ok(Self {
            reader: Some(reader),
            mirror: shared,
            pressure: Mutex::new(Pressure::new(threshold)),
            enabled,
            stop,
            monitor,
        })
    }

    pub fn read(
        &self,
        id: usize,
        output: &mut [u8],
        remote: impl FnOnce(
            Range, &mut [u8], bool
        ) -> io::Result<bool>,
    ) -> io::Result<Source> {
        if !self.enabled {
            let range = *self.mirror.ranges.get(id)
                .ok_or_else(|| {
                    io::Error::other("Invalid range")
                })?;

            if output.len() != range.len as usize {
                return Err(io::Error::other("Invalid length"));
            }

            remote(range, output, false)?;
            return Ok(Source::Remote);
        }

        self.reader.as_ref().unwrap().read(
            id, output, |range, buf| {
                let pressure =
                    self.pressure.lock().unwrap().active();

                let start = Instant::now();

                let result = remote(range, buf, pressure);

                self.pressure.lock().unwrap()
                    .observe(start.elapsed());

                result.map(|hint| hint && pressure)
            }
        )
    }

    pub fn network_pressure(&self) -> bool {
        self.pressure.lock().unwrap().active()
    }

    pub fn capacity(&self) -> u64 {
        self.mirror.capacity()
    }

    pub fn used(&self) -> u64 {
        self.mirror.used()
    }

    pub fn stats(&self) -> Stats {
        self.reader.as_ref().unwrap().stats()
    }

    fn stop_monitor(&mut self) {
        if let Some(tx) = self.stop.take() {
            let _ = tx.send(());
        }

        if let Some(t) = self.monitor.take() {
            let _ = t.join();
        }
    }

    pub fn finish(mut self) -> io::Result<Stats> {
        self.stop_monitor();
        self.reader.take().unwrap().finish()
    }
}

impl Drop for ManagedReader {
    fn drop(&mut self) {
        self.stop_monitor();
    }
}

// Linux host filesystem space probe.
#[cfg(target_os = "linux")]
pub fn free_space(
    path: &std::path::Path,
) -> io::Result<u64> {
    let result = std::process::Command::new("df")
        .arg("-Pk")
        .arg("--")
        .arg(path)
        .output()?;

    if !result.status.success() {
        return Err(io::Error::other("df failed"));
    }

    let text = String::from_utf8_lossy(&result.stdout);

    let available = text.lines().last()
        .and_then(|l| l.split_whitespace().nth(3))
        .and_then(|v| v.parse::<u64>().ok())
        .ok_or_else(|| {
            io::Error::other("Invalid df response")
        })?;

    Ok(available.saturating_mul(1024))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{
        AtomicU64, Ordering
    };

    #[test]
    fn pressure_hysteresis() {
        let mut p = Pressure::new(
            Duration::from_millis(8)
        );

        for _ in 0..3 {
            p.observe(Duration::from_millis(20));
        }

        assert!(p.active());

        for _ in 0..6 {
            p.observe(Duration::from_millis(1));
        }

        assert!(!p.active());
    }

    #[test]
    fn automatic_capacity_monitor() {
        let d = std::env::temp_dir().join(
            format!("mirror-controller-{}", std::process::id())
        );

        let _ = std::fs::remove_dir_all(&d);

        let mirror = Mirror::open(
            &d,
            [9; 32],
            8192,
            vec![
                Range { offset: 64, len: 4096 }
            ],
            0,
        ).unwrap();

        let free = Arc::new(
            AtomicU64::new(64 * 1024 * 1024)
        );

        let f = free.clone();

        let reader = ManagedReader::new(
            mirror,
            Settings {
                enabled: true,
                reserve_bytes: 0,
                ..Settings::default()
            },
            move || Ok((f.load(Ordering::Relaxed), 0)),
            Duration::from_millis(100),
            Duration::from_millis(8),
        ).unwrap();

        assert_eq!(reader.capacity(), 2048);

        free.store(0, Ordering::Relaxed);

        for _ in 0..40 {
            if reader.capacity() == 0 {
                break;
            }
            thread::sleep(Duration::from_millis(50));
        }

        assert_eq!(reader.capacity(), 0);

        reader.finish().unwrap();

        std::fs::remove_dir_all(d).unwrap();
    }
}
