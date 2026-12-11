// SPDX-License-Identifier: GPL-3.0-or-later
//! Multi-volume compact mirror coordinator.
//! Divides one source-wide budget across ordered volumes without duplicating chunks.

use crate::{
    Mirror, Range,
    controller::Pressure,
    policy::{Mode, Settings, VolumeSpace, plan_volumes},
    reader::{Source, Stats},
};
use hybrid_mirror_portable::storage::validate_ranges;
use std::{
    io,
    path::PathBuf,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
        mpsc::{self, Sender, SyncSender, TrySendError},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

const HEADROOM: u64 = 8 * 1024 * 1024;
const MAX_CHUNK: usize = 256 * 1024;
const QUEUE: usize = 16;
const BATCH: usize = 8;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VolumeTarget {
    pub volume_id: u64,
    pub dir: PathBuf,
    pub enabled: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VolumeStatus {
    pub volume_id: u64,
    pub enabled: bool,
    pub read_enabled: bool,
    pub used_bytes: u64,
    pub capacity_bytes: u64,
}

struct VolumeSlot {
    volume_id: u64,
    enabled: bool,
    read_enabled: AtomicBool,
    mirror: Option<Mirror>,
}

#[derive(Default)]
struct Counters {
    hits: AtomicU64,
    misses: AtomicU64,
    written: AtomicU64,
    skipped: AtomicU64,
    errors: AtomicU64,
}

type Job = (usize, Vec<u8>);

/// Snapshot of free space per volume_id and bytes used by other cached sources.
pub type SpaceSnapshot = (Vec<(u64, u64)>, u64);

fn apply_capacity_plan(
    volumes: &[VolumeSlot],
    settings: Settings,
    source_bytes: u64,
    probe: &impl Fn() -> io::Result<SpaceSnapshot>,
) -> io::Result<()> {
    let (free_list, other_mirror_bytes) = match probe() {
        Ok(v) => v,
        Err(e) => {
            for v in volumes {
                if let Some(m) = &v.mirror {
                    m.set_capacity(m.used());
                }
            }
            return Err(e);
        }
    };

    let spaces: Vec<VolumeSpace> = volumes
        .iter()
        .map(|v| {
            let existing_bytes = v.mirror.as_ref().map_or(0, |m| m.used());
            let free_bytes = free_list
                .iter()
                .find(|(id, _)| *id == v.volume_id)
                .map_or(0, |(_, free)| *free);
            VolumeSpace {
                volume_id: v.volume_id,
                enabled: v.enabled && v.mirror.is_some(),
                existing_bytes,
                free_bytes,
            }
        })
        .collect();

    let plans = plan_volumes(settings, source_bytes, other_mirror_bytes, &spaces)
        .map_err(io::Error::other)?;

    for (v, plan) in volumes.iter().zip(plans.iter()) {
        v.read_enabled.store(plan.read_enabled, Ordering::Release);
        if let Some(m) = &v.mirror {
            let cap = if plan.read_enabled {
                m.used().saturating_add(plan.growth_bytes)
            } else {
                m.used()
            };
            m.set_capacity(cap);
        }
    }

    Ok(())
}

pub struct MultiVolumeSession {
    ranges: Vec<Range>,
    volumes: Arc<Vec<VolumeSlot>>,
    volume_errors: Vec<(u64, String)>,
    counters: Arc<Counters>,
    pressure: Mutex<Pressure>,
    active: bool,
    tx: Option<SyncSender<Job>>,
    writer: Option<JoinHandle<()>>,
    stop: Option<Sender<()>>,
    monitor: Option<JoinHandle<()>>,
}
impl MultiVolumeSession {
    pub fn open(
        targets: Vec<VolumeTarget>,
        identity: [u8; 32],
        source_size: u64,
        ranges: Vec<Range>,
        mut settings: Settings,
        probe: impl Fn() -> io::Result<SpaceSnapshot> + Send + 'static,
        interval: Duration,
        threshold: Duration,
    ) -> io::Result<Self> {
        if !validate_ranges(source_size, &ranges) || settings.max_percent > 100 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid source or settings",
            ));
        }

        for (i, t) in targets.iter().enumerate() {
            if targets[..i].iter().any(|prev| prev.volume_id == t.volume_id) {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "duplicate filesystem identity",
                ));
            }
        }

        settings.reserve_bytes = settings.reserve_bytes.saturating_add(HEADROOM);

        let active = settings.enabled && settings.mode != Mode::Off;
        let mut slots = Vec::with_capacity(targets.len());
        let mut volume_errors = Vec::new();

        for target in targets {
            let has_existing = target.dir.join("compact.data").exists()
                || target.dir.join("compact.map").exists();

            if !active || (!target.enabled && !has_existing) {
                slots.push(VolumeSlot {
                    volume_id: target.volume_id,
                    enabled: target.enabled,
                    read_enabled: AtomicBool::new(false),
                    mirror: None,
                });
                continue;
            }

            match Mirror::open(&target.dir, identity, source_size, ranges.clone(), 0) {
                Ok(mirror) => {
                    slots.push(VolumeSlot {
                        volume_id: target.volume_id,
                        enabled: target.enabled,
                        read_enabled: AtomicBool::new(active && target.enabled),
                        mirror: Some(mirror),
                    });
                }
                Err(e) => {
                    volume_errors.push((target.volume_id, e.to_string()));
                    slots.push(VolumeSlot {
                        volume_id: target.volume_id,
                        enabled: target.enabled,
                        read_enabled: AtomicBool::new(false),
                        mirror: None,
                    });
                }
            }
        }

        let volumes = Arc::new(slots);
        let counters = Arc::new(Counters::default());
        let has_usable_volume = volumes
            .iter()
            .any(|v| v.enabled && v.mirror.is_some());

        let (tx, writer, stop, monitor) = if active && has_usable_volume {
            let probe = Arc::new(Mutex::new(probe));
            {
                let p = probe.lock().unwrap();
                let _ = apply_capacity_plan(&volumes, settings, source_size, &*p);
            }

            let (tx, rx) = mpsc::sync_channel::<Job>(QUEUE);
            let w_vols = volumes.clone();
            let w_cnt = counters.clone();
            let w_probe = probe.clone();
            let writer = thread::Builder::new()
                .name("mirror-mv-writer".into())
                .spawn(move || {
                    while let Ok(first) = rx.recv() {
                        let mut batch = vec![first];
                        while batch.len() < BATCH {
                            match rx.try_recv() {
                                Ok(job) => batch.push(job),
                                Err(_) => break,
                            }
                        }

                        let probe_ok = {
                            let p = w_probe.lock().unwrap();
                            apply_capacity_plan(&w_vols, settings, source_size, &*p).is_ok()
                        };

                        if !probe_ok {
                            w_cnt.skipped.fetch_add(batch.len() as u64, Ordering::Relaxed);
                            w_cnt.errors.fetch_add(1, Ordering::Relaxed);
                            continue;
                        }

                        let mut unique: Vec<(usize, Vec<u8>)> = Vec::with_capacity(batch.len());
                        for (id, data) in batch {
                            if unique.iter().any(|(seen, _)| *seen == id) {
                                continue;
                            }
                            let already_present = w_vols.iter().any(|v| {
                                v.read_enabled.load(Ordering::Acquire)
                                    && v.mirror.as_ref().is_some_and(|m| {
                                        m.state.read().unwrap().slots.get(id).is_some_and(|s| s.is_some())
                                    })
                            });
                            if !already_present {
                                unique.push((id, data));
                            }
                        }

                        if unique.is_empty() {
                            continue;
                        }
                        let mut cursor = 0usize;
                        for v in w_vols.iter() {
                            if cursor >= unique.len() {
                                break;
                            }
                            if !v.read_enabled.load(Ordering::Acquire) {
                                continue;
                            }
                            let Some(m) = &v.mirror else {
                                continue;
                            };

                            let mut headroom = m.capacity().saturating_sub(m.used());
                            if headroom == 0 {
                                continue;
                            }

                            let mut slice_items: Vec<(usize, &[u8])> = Vec::new();
                            while cursor < unique.len() {
                                let (id, ref buf) = unique[cursor];
                                let len = buf.len() as u64;
                                if len > headroom {
                                    break;
                                }
                                headroom -= len;
                                slice_items.push((id, buf.as_slice()));
                                cursor += 1;
                            }

                            if !slice_items.is_empty() {
                                match m.store_batch(&slice_items) {
                                    Ok(written) => {
                                        w_cnt.written.fetch_add(written, Ordering::Relaxed);
                                    }
                                    Err(_) => {
                                        v.read_enabled.store(false, Ordering::Release);
                                        w_cnt.errors.fetch_add(1, Ordering::Relaxed);
                                    }
                                }
                            }
                        }

                        if cursor < unique.len() {
                            w_cnt
                                .skipped
                                .fetch_add((unique.len() - cursor) as u64, Ordering::Relaxed);
                        }
                    }
                })?;

            let (stop_tx, stop_rx) = mpsc::channel();
            let m_vols = volumes.clone();
            let interval = interval.max(Duration::from_millis(100));
            let monitor = thread::Builder::new()
                .name("mirror-mv-monitor".into())
                .spawn(move || {
                    while let Err(mpsc::RecvTimeoutError::Timeout) = stop_rx.recv_timeout(interval) {
                        let p = probe.lock().unwrap();
                        let _ = apply_capacity_plan(&m_vols, settings, source_size, &*p);
                    }
                })?;

            (Some(tx), Some(writer), Some(stop_tx), Some(monitor))
        } else {
            (None, None, None, None)
        };

        Ok(Self {
            ranges,
            volumes,
            volume_errors,
            counters,
            pressure: Mutex::new(Pressure::new(threshold)),
            active,
            tx,
            writer,
            stop,
            monitor,
        })
    }
    pub fn volume_errors(&self) -> &[(u64, String)] {
        &self.volume_errors
    }

    pub fn volume_statuses(&self) -> Vec<VolumeStatus> {
        self.volumes
            .iter()
            .map(|v| VolumeStatus {
                volume_id: v.volume_id,
                enabled: v.enabled,
                read_enabled: v.read_enabled.load(Ordering::Acquire),
                used_bytes: v.mirror.as_ref().map_or(0, |m| m.used()),
                capacity_bytes: v.mirror.as_ref().map_or(0, |m| m.capacity()),
            })
            .collect()
    }

    pub fn read(
        &self,
        id: usize,
        output: &mut [u8],
        remote: impl FnOnce(Range, &mut [u8], bool) -> io::Result<bool>,
    ) -> io::Result<Source> {
        let range = *self
            .ranges
            .get(id)
            .ok_or_else(|| io::Error::other("invalid range"))?;
        if output.len() != range.len as usize {
            return Err(io::Error::other("invalid length"));
        }

        if self.active {
            for v in self.volumes.iter() {
                if !v.read_enabled.load(Ordering::Acquire) {
                    continue;
                }
                if let Some(m) = &v.mirror {
                    if m.read_local(id, output) {
                        self.counters.hits.fetch_add(1, Ordering::Relaxed);
                        return Ok(Source::Local);
                    }
                }
            }
        }

        self.counters.misses.fetch_add(1, Ordering::Relaxed);

        if !self.active {
            remote(range, output, false)?;
            return Ok(Source::Remote);
        }

        let pressure = self.pressure.lock().unwrap().active();
        let start = Instant::now();
        let hint = remote(range, output, pressure)?;
        self.pressure.lock().unwrap().observe(start.elapsed());

        if hint && pressure && output.len() <= MAX_CHUNK {
            if let Some(tx) = &self.tx {
                let mut total_headroom = 0u64;
                let mut already_cached = false;
                for v in self.volumes.iter() {
                    if !v.read_enabled.load(Ordering::Acquire) {
                        continue;
                    }
                    if let Some(m) = &v.mirror {
                        let s = m.state.read().unwrap();
                        if s.slots.get(id).is_some_and(|slot| slot.is_some()) {
                            already_cached = true;
                            break;
                        }
                        total_headroom = total_headroom
                            .saturating_add(m.capacity().saturating_sub(s.used));
                    }
                }

                if !already_cached && total_headroom >= range.len as u64 {
                    match tx.try_send((id, output.to_vec())) {
                        Ok(()) => {}
                        Err(TrySendError::Full(_) | TrySendError::Disconnected(_)) => {
                            self.counters.skipped.fetch_add(1, Ordering::Relaxed);
                        }
                    }
                }
            }
        }

        Ok(Source::Remote)
    }

    pub fn network_pressure(&self) -> bool {
        self.pressure.lock().unwrap().active()
    }

    pub fn stats(&self) -> Stats {
        let c = &self.counters;
        Stats {
            hits: c.hits.load(Ordering::Relaxed),
            misses: c.misses.load(Ordering::Relaxed),
            written_bytes: c.written.load(Ordering::Relaxed),
            skipped: c.skipped.load(Ordering::Relaxed),
            errors: c.errors.load(Ordering::Relaxed),
        }
    }

    fn stop_threads(&mut self) {
        if let Some(stop_tx) = self.stop.take() {
            let _ = stop_tx.send(());
        }
        if let Some(t) = self.monitor.take() {
            let _ = t.join();
        }
        self.tx.take();
        if let Some(t) = self.writer.take() {
            let _ = t.join();
        }
    }

    pub fn finish(mut self) -> io::Result<Stats> {
        self.stop_threads();
        Ok(self.stats())
    }
}

impl Drop for MultiVolumeSession {
    fn drop(&mut self) {
        self.stop_threads();
    }
}
#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("mv-mirror-{}-{}", tag, std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        d
    }

    fn warm_pressure(session: &MultiVolumeSession) {
        let mut b = [0u8; 4];
        for _ in 0..3 {
            let _ = session.read(0, &mut b, |_, out, _| {
                thread::sleep(Duration::from_millis(3));
                out.copy_from_slice(b"warm");
                Ok(false)
            });
        }
        assert!(session.network_pressure());
    }

    #[test]
    fn spills_across_volumes_under_single_budget() {
        let base = temp_dir("spill");
        let v1 = base.join("vol1");
        let v2 = base.join("vol2");
        let ranges = vec![
            Range { offset: 0, len: 4 },
            Range { offset: 4096, len: 4 },
            Range { offset: 8192, len: 4 },
        ];
        let reserve = 100 * 1024 * 1024;
        let settings = Settings {
            enabled: true,
            mode: Mode::Manual,
            manual_bytes: 9,
            max_percent: 100,
            reserve_bytes: reserve,
            ..Settings::default()
        };
        let v1_probe = v1.clone();
        let free2 = reserve + HEADROOM + 1024;

        let session = MultiVolumeSession::open(
            vec![
                VolumeTarget { volume_id: 101, dir: v1.clone(), enabled: true },
                VolumeTarget { volume_id: 202, dir: v2.clone(), enabled: true },
            ],
            [5; 32],
            16384,
            ranges.clone(),
            settings,
            move || {
                let used1 = std::fs::metadata(v1_probe.join("compact.data")).map(|m| m.len()).unwrap_or(0);
                let free1 = (reserve + HEADROOM + 4).saturating_sub(used1);
                Ok((vec![(101, free1), (202, free2)], 0))
            },
            Duration::from_millis(200),
            Duration::from_millis(1),
        )
        .unwrap();

        warm_pressure(&session);

        let mut buf = [0u8; 4];
        for (id, payload) in [(0, b"aaaa"), (1, b"bbbb"), (2, b"cccc")] {
            assert_eq!(
                session
                    .read(id, &mut buf, |_, out, _| {
                        thread::sleep(Duration::from_millis(3));
                        out.copy_from_slice(payload);
                        Ok(true)
                    })
                    .unwrap(),
                Source::Remote
            );
        }

        let stats = session.finish().unwrap();
        assert_eq!(stats.written_bytes, 8);

        let m1 = Mirror::open(&v1, [5; 32], 16384, ranges.clone(), 16384).unwrap();
        let m2 = Mirror::open(&v2, [5; 32], 16384, ranges, 16384).unwrap();
        assert_eq!(m1.used(), 4);
        assert_eq!(m2.used(), 4);
        assert!(m1.read_local(0, &mut buf));
        assert_eq!(&buf, b"aaaa");
        assert!(m2.read_local(1, &mut buf));
        assert_eq!(&buf, b"bbbb");
        assert!(!m1.read_local(2, &mut buf));
        assert!(!m2.read_local(2, &mut buf));

        drop(m1);
        drop(m2);
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn disabled_volume_counts_budget_and_never_reads_or_creates_dir() {
        let base = temp_dir("disabled");
        let v_disabled_existing = base.join("vol_disabled_existing");
        let v_disabled_absent = base.join("vol_disabled_absent");
        let v_enabled = base.join("vol_enabled");
        let ranges = vec![
            Range { offset: 0, len: 4 },
            Range { offset: 4096, len: 4 },
            Range { offset: 8192, len: 4 },
        ];

        {
            let m = Mirror::open(&v_disabled_existing, [8; 32], 16384, ranges.clone(), 16384).unwrap();
            assert_eq!(m.store_batch(&[(0, b"old0")]).unwrap(), 4);
        }

        let settings = Settings {
            enabled: true,
            mode: Mode::Manual,
            manual_bytes: 9,
            max_percent: 100,
            reserve_bytes: 0,
            ..Settings::default()
        };

        let session = MultiVolumeSession::open(
            vec![
                VolumeTarget { volume_id: 1, dir: v_disabled_existing.clone(), enabled: false },
                VolumeTarget { volume_id: 2, dir: v_disabled_absent.clone(), enabled: false },
                VolumeTarget { volume_id: 3, dir: v_enabled.clone(), enabled: true },
            ],
            [8; 32],
            16384,
            ranges.clone(),
            settings,
            || Ok((vec![(1, 100 * 1024 * 1024), (2, 100 * 1024 * 1024), (3, 100 * 1024 * 1024)], 0)),
            Duration::from_millis(200),
            Duration::from_millis(1),
        )
        .unwrap();

        assert!(!v_disabled_absent.exists());
        warm_pressure(&session);

        let mut buf = [0u8; 4];
        assert_eq!(
            session
                .read(0, &mut buf, |_, out, _| {
                    thread::sleep(Duration::from_millis(3));
                    out.copy_from_slice(b"new0");
                    Ok(true)
                })
                .unwrap(),
            Source::Remote
        );
        assert_eq!(&buf, b"new0");

        assert_eq!(
            session
                .read(1, &mut buf, |_, out, _| {
                    thread::sleep(Duration::from_millis(3));
                    out.copy_from_slice(b"new1");
                    Ok(true)
                })
                .unwrap(),
            Source::Remote
        );

        let stats = session.finish().unwrap();
        assert_eq!(stats.hits, 0);
        assert_eq!(stats.written_bytes, 4);

        let m_en = Mirror::open(&v_enabled, [8; 32], 16384, ranges, 16384).unwrap();
        assert_eq!(m_en.used(), 4);
        assert!(m_en.read_local(0, &mut buf));
        assert_eq!(&buf, b"new0");

        drop(m_en);
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn rejects_duplicate_volume_ids() {
        let base = temp_dir("dup");
        let res = MultiVolumeSession::open(
            vec![
                VolumeTarget { volume_id: 42, dir: base.join("a"), enabled: true },
                VolumeTarget { volume_id: 42, dir: base.join("b"), enabled: true },
            ],
            [1; 32],
            16384,
            vec![Range { offset: 0, len: 4 }],
            Settings { enabled: true, ..Settings::default() },
            || Ok((vec![(42, 100 * 1024 * 1024)], 0)),
            Duration::from_millis(200),
            Duration::from_millis(8),
        );
        assert!(res.is_err());
    }
}
