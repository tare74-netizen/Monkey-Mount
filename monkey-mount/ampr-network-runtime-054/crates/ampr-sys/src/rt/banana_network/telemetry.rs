//! Read metadata for Network Server 5. Readers push into a bounded lock-free
//! ring and never wait; one sender thread drains it. A full ring drops events.
use core::cell::UnsafeCell;
use core::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};

pub(crate) const SOURCE_LAN: u8 = 1;
pub(crate) const SOURCE_USB: u8 = 2;
pub(crate) const SOURCE_SSD: u8 = 3;
pub(crate) const BATCH: usize = 64;
pub(crate) const BODY_MAX: usize = 4096;
const CAPACITY: usize = 2048;
const NAME_MAX: usize = 32;
const EVENT_BYTES: usize = 56;
const HEAD_BYTES: usize = 40;
/// Meter counters appended by DEEP LEARN: seven u64 after the events.
pub(crate) const METER_BYTES: usize = 56;
pub(crate) const WAIT_WORDS: usize = 7;
pub(crate) const WAIT_BYTES: usize = WAIT_WORDS * 8;

/// Protected by the existing PACK_M. No additional reader mutex.
/// Time is wall-clock time, not the sum of waiting worker times.
#[derive(Clone, Copy, Default)]
pub(crate) struct DualWait {
    started_ns: u64,
    elapsed_ns: u64,
    episodes: u64,
}

impl DualWait {
    pub(crate) fn active(&self) -> bool {
        self.started_ns != 0
    }

    pub(crate) fn begin(&mut self, now: u64) {
        if self.started_ns == 0 && now != 0 {
            self.started_ns = now;
            self.episodes = self.episodes.saturating_add(1);
        }
    }

    pub(crate) fn end(&mut self, now: u64) {
        if self.started_ns != 0 {
            self.elapsed_ns = self.elapsed_ns.saturating_add(
                now.saturating_sub(self.started_ns)
            );
            self.started_ns = 0;
        }
    }

    pub(crate) fn snapshot(&self, now: u64) -> (u64, u64, bool) {
        let open = if self.started_ns != 0 {
            now.saturating_sub(self.started_ns)
        } else {
            0
        };

        (
            self.elapsed_ns.saturating_add(open) / 1000,
            self.episodes,
            self.active(),
        )
    }
}

/// Conservative whole-pool data starvation predicate.
/// An idle engine without outstanding demand never qualifies.
pub(crate) fn all_workers_data_wait(
    live: u32,
    idle: u32,
    spawning: u32,
    runnable: u32,
    active: u32,
    waiting: u32,
) -> bool {
    live != 0
        && live == idle
        && spawning == 0
        && runnable == 0
        && active != 0
        && active == waiting
}

/// Single reads are synchronous on a worker.
/// This is cumulative worker-time, not whole-engine wall-time.
static SINGLE_WAIT_NS: AtomicU64 = AtomicU64::new(0);
static SINGLE_WAIT_COUNT: AtomicU64 = AtomicU64::new(0);

pub(crate) fn record_single_wait(started: u64, finished: u64) {
    if started == 0 || finished < started {
        return;
    }
    SINGLE_WAIT_NS.fetch_add(finished - started, Ordering::Relaxed);
    SINGLE_WAIT_COUNT.fetch_add(1, Ordering::Release);
}

pub(crate) fn reset_single_wait() {
    SINGLE_WAIT_NS.store(0, Ordering::Relaxed);
    SINGLE_WAIT_COUNT.store(0, Ordering::Release);
}

pub(crate) fn single_wait_snapshot() -> (u64, u64) {
    let count = SINGLE_WAIT_COUNT.load(Ordering::Acquire);
    let elapsed = SINGLE_WAIT_NS.load(Ordering::Relaxed);
    (elapsed / 1000, count)
}


// Unknown values are explicit and are never interpreted as zero.
pub(crate) const UNKNOWN_TIME: u64 = u64::MAX;
pub(crate) const UNKNOWN_DEPTH: u16 = u16::MAX;

static NEXT_REQUEST_ID: AtomicU64 = AtomicU64::new(1);

pub(crate) fn next_request_id() -> u64 {
    NEXT_REQUEST_ID.fetch_add(1, Ordering::Relaxed)
}

#[derive(Clone, Copy)]
pub(crate) struct DispatchTiming {
    pub queued_at_us: u64,
    pub claimed_at_us: u64,
    pub queued_windows: u16,
    pub claimed_windows: u16,
}

impl DispatchTiming {
    pub(crate) const UNKNOWN: Self = Self {
        queued_at_us: UNKNOWN_TIME,
        claimed_at_us: UNKNOWN_TIME,
        queued_windows: UNKNOWN_DEPTH,
        claimed_windows: UNKNOWN_DEPTH,
    };

    pub(crate) fn from_claim(
        queued_ns: u64,
        claimed_ns: u64,
        queued_windows: u16,
        claimed_windows: u16,
    ) -> Self {
        if claimed_ns == 0 {
            return Self::UNKNOWN;
        }
        Self {
            queued_at_us: if queued_ns != 0 && queued_ns <= claimed_ns {
                queued_ns / 1000
            } else {
                UNKNOWN_TIME
            },
            claimed_at_us: claimed_ns / 1000,
            queued_windows,
            claimed_windows,
        }
    }
}

#[derive(Clone, Copy)]
pub(crate) struct Event {
    pub start_us: u64,
    pub end_us: u64,
    pub offset: u64,
    pub length: u32,
    pub latency_us: u32,
    pub volume: u16,
    pub source: u8,
    pub ok: bool,
    pub request_id: u64,
    pub dispatch: DispatchTiming,
}
impl Event {
    pub(crate) const EMPTY: Self =
        Self { start_us: 0, end_us: 0, offset: 0, length: 0, latency_us: 0, volume: 0, source: 0, ok: false,
            request_id: 0, dispatch: DispatchTiming::UNKNOWN };
}

/// `turn` is the slot's lap count: 2*lap when free, 2*lap+1 when filled.
struct Slot {
    turn: AtomicUsize,
    event: UnsafeCell<Event>,
}

pub(crate) struct Ring {
    slots: [Slot; CAPACITY],
    head: AtomicUsize,
    tail: AtomicUsize,
    dropped: AtomicU64,
    pub(crate) enabled: AtomicBool,
}
// A slot's event is touched only by the thread that won its position.
unsafe impl Sync for Ring {}

impl Ring {
    pub(crate) const fn new() -> Self {
        Self {
            slots: [const { Slot { turn: AtomicUsize::new(0), event: UnsafeCell::new(Event::EMPTY) } };
                CAPACITY],
            head: AtomicUsize::new(0),
            tail: AtomicUsize::new(0),
            dropped: AtomicU64::new(0),
            enabled: AtomicBool::new(false),
        }
    }

    /// Any number of producers. Never blocks on the consumer.
    pub(crate) fn push(&self, event: Event) {
        let mut at = self.head.load(Ordering::Relaxed);
        loop {
            let slot = &self.slots[at % CAPACITY];
            let free = (at / CAPACITY).wrapping_mul(2);
            let turn = slot.turn.load(Ordering::Acquire);
            if turn == free {
                match self.head.compare_exchange_weak(at, at.wrapping_add(1), Ordering::Relaxed, Ordering::Relaxed) {
                    Ok(_) => {
                        unsafe { *slot.event.get() = event };
                        slot.turn.store(free.wrapping_add(1), Ordering::Release);
                        return;
                    }
                    Err(now) => at = now,
                }
            } else {
                let now = self.head.load(Ordering::Relaxed);
                if now == at {
                    self.dropped.fetch_add(1, Ordering::Relaxed);
                    return;
                }
                at = now;
            }
        }
    }

    /// Single consumer only.
    pub(crate) fn pop(&self) -> Option<Event> {
        let at = self.tail.load(Ordering::Relaxed);
        let slot = &self.slots[at % CAPACITY];
        let filled = (at / CAPACITY).wrapping_mul(2).wrapping_add(1);
        if slot.turn.load(Ordering::Acquire) != filled {
            return None;
        }
        let event = unsafe { *slot.event.get() };
        slot.turn.store(filled.wrapping_add(1), Ordering::Release);
        self.tail.store(at.wrapping_add(1), Ordering::Relaxed);
        Some(event)
    }

    /// Account for drained but unconfirmed metadata.
    pub(crate) fn lose(&self, n: u64) {
        self.dropped.fetch_add(n, Ordering::Relaxed);
    }

    pub(crate) fn dropped(&self) -> u64 {
        self.dropped.load(Ordering::Relaxed)
    }
}


// MTS1 stream. Preserve actual start/end timestamps; the server computes
// elapsed time. One record per event, independent of any display interval.
pub(crate) const RAW_MAX_ROOT: usize = BODY_MAX - (40 + 1 + 3 + 32 + 56 + 1);
pub(crate) const RAW_RECORD_MAX: usize = 128;

pub(crate) fn raw_open(buf: &mut [u8], archive: &[u8;16], session: u64,
    root: &[u8]) -> Option<usize> {
    if session == 0 || root.len() > RAW_MAX_ROOT { return None; }
    let len = 30 + root.len();
    let b = buf.get_mut(..len)?;
    b[..4].copy_from_slice(b"MTS1");
    b[4..20].copy_from_slice(archive);
    b[20..28].copy_from_slice(&session.to_be_bytes());
    b[28..30].copy_from_slice(&(root.len() as u16).to_be_bytes());
    b[30..].copy_from_slice(root);
    Some(len)
}

fn raw_prefix(buf: &mut [u8], kind: u8, sequence: u64, dropped: u64) -> Option<()> {
    if sequence == 0 || buf.len() < 17 { return None; }
    buf[0] = kind;
    buf[1..9].copy_from_slice(&sequence.to_be_bytes());
    buf[9..17].copy_from_slice(&dropped.to_be_bytes());
    Some(())
}

pub(crate) fn raw_read(buf: &mut [u8;RAW_RECORD_MAX], sequence: u64, dropped: u64,
    e: &Event, name: &[u8]) -> Option<usize> {
    if name.is_empty() || name.len() > NAME_MAX || e.start_us == 0
        || e.end_us < e.start_us || e.length == 0 || !matches!(e.source, 1..=3)
    { return None; }
    raw_prefix(buf, 1, sequence, dropped)?;
    let b = &mut buf[17..];
    b[..8].copy_from_slice(&e.start_us.to_be_bytes());
    b[8..16].copy_from_slice(&e.end_us.to_be_bytes());
    b[16..24].copy_from_slice(&e.offset.to_be_bytes());
    b[24..28].copy_from_slice(&e.length.to_be_bytes());
    b[28..30].copy_from_slice(&e.volume.to_be_bytes());
    b[30] = e.source;
    b[31] = u8::from(e.ok);
    b[32..40].copy_from_slice(&e.request_id.to_be_bytes());
    b[40..48].copy_from_slice(&e.dispatch.queued_at_us.to_be_bytes());
    b[48..56].copy_from_slice(&e.dispatch.claimed_at_us.to_be_bytes());
    b[56..58].copy_from_slice(&e.dispatch.queued_windows.to_be_bytes());
    b[58..60].copy_from_slice(&e.dispatch.claimed_windows.to_be_bytes());
    b[60] = name.len() as u8;
    b[61..61+name.len()].copy_from_slice(name);
    Some(17 + 61 + name.len())
}

pub(crate) fn raw_wait(buf: &mut [u8;RAW_RECORD_MAX], sequence: u64, dropped: u64,
    sample: &[u64; WAIT_WORDS]) -> Option<usize> {
    raw_prefix(buf, 2, sequence, dropped)?;
    for (out,value) in buf[17..17+WAIT_BYTES].chunks_exact_mut(8).zip(sample) {
        out.copy_from_slice(&value.to_be_bytes());
    }
    Some(17 + WAIT_BYTES)
}

pub(crate) fn raw_tick(buf: &mut [u8;RAW_RECORD_MAX], sequence: u64, dropped: u64,
    sample_us: u64) -> Option<usize> {
    if sample_us == 0 { return None; }
    raw_prefix(buf, 3, sequence, dropped)?;
    buf[17..25].copy_from_slice(&sample_us.to_be_bytes());
    Some(25)
}

/// Largest batch that fits one request whatever volumes it names.
pub(crate) fn batch_limit(root_len: usize) -> usize {
    (BODY_MAX.saturating_sub(HEAD_BYTES + 2 + root_len + METER_BYTES + WAIT_BYTES) / (EVENT_BYTES + 3 + NAME_MAX)).min(BATCH)
}

struct Out<'a> {
    buf: &'a mut [u8; BODY_MAX],
    len: usize,
}
impl Out<'_> {
    fn put(&mut self, b: &[u8]) -> Option<()> {
        self.buf.get_mut(self.len..self.len + b.len())?.copy_from_slice(b);
        self.len += b.len();
        Some(())
    }
}

/// MTL3: existing 28-byte event followed by request_id u64,
/// queued_at_us u64, claimed_at_us u64 and two u16 window counts.
/// A final flags byte: bit 0 meter, bit 1 data-wait snapshot.
/// Optional meter precedes the optional seven-word data-wait snapshot.
/// Big endian. Merged USB windows share one request_id.
pub(crate) fn encode(
    buf: &mut [u8; BODY_MAX],
    archive: &[u8; 16],
    session: u64,
    dropped: u64,
    root: &[u8],
    events: &[Event],
    name: &mut dyn FnMut(u16, &mut [u8; NAME_MAX]) -> Option<usize>,
) -> Option<usize> {
    if events.len() > BATCH {
        return None;
    }
    let mut o = Out { buf, len: 0 };
    o.put(b"MTL3")?;
    o.put(archive)?;
    o.put(&session.to_be_bytes())?;
    o.put(&dropped.to_be_bytes())?;
    o.put(&u16::try_from(root.len()).ok()?.to_be_bytes())?;
    o.put(&(events.len() as u16).to_be_bytes())?;
    o.put(root)?;
    let first = |i: usize| events[..i].iter().all(|e| e.volume != events[i].volume);
    o.put(&[(0..events.len()).filter(|&i| first(i)).count() as u8])?;
    for i in (0..events.len()).filter(|&i| first(i)) {
        let mut text = [0u8; NAME_MAX];
        let n = name(events[i].volume, &mut text)?;
        o.put(&events[i].volume.to_be_bytes())?;
        o.put(&[n as u8])?;
        o.put(text.get(..n)?)?;
    }
    for e in events {
        o.put(&e.end_us.to_be_bytes())?;
        o.put(&e.offset.to_be_bytes())?;
        o.put(&e.length.to_be_bytes())?;
        o.put(&e.latency_us.to_be_bytes())?;
        o.put(&e.volume.to_be_bytes())?;
        o.put(&[e.source, u8::from(e.ok)])?;
        o.put(&e.request_id.to_be_bytes())?;
        o.put(&e.dispatch.queued_at_us.to_be_bytes())?;
        o.put(&e.dispatch.claimed_at_us.to_be_bytes())?;
        o.put(&e.dispatch.queued_windows.to_be_bytes())?;
        o.put(&e.dispatch.claimed_windows.to_be_bytes())?;
    }
    o.put(&[0])?;
    Some(o.len)
}

/// Append the optional MTL3 meter counters without changing its magic.
pub(crate) fn append_meter(buf: &mut [u8; BODY_MAX], len: usize, meter: &[u64; 7]) -> Option<usize> {
    if len == 0 || buf.get(..4)? != b"MTL3" || *buf.get(len - 1)? != 0 {
        return None;
    }
    let tail = buf.get_mut(len..len.checked_add(METER_BYTES)?)?;
    for (out, value) in tail.chunks_exact_mut(8).zip(meter) {
        out.copy_from_slice(&value.to_be_bytes());
    }
    buf[len - 1] = 1;
    Some(len + METER_BYTES)
}

/// Add the wait extension after the optional meter.
/// Existing MTL3 batches with flags 0/1 remain valid.
pub(crate) fn append_wait(
    buf: &mut [u8; BODY_MAX],
    len: usize,
    has_meter: bool,
    sample: &[u64; WAIT_WORDS],
) -> Option<usize> {
    let meter_len = if has_meter { METER_BYTES } else { 0 };
    let flag = len.checked_sub(1 + meter_len)?;

    if buf.get(..4)? != b"MTL3"
        || *buf.get(flag)? != u8::from(has_meter)
    {
        return None;
    }

    let end = len.checked_add(WAIT_BYTES)?;
    let tail = buf.get_mut(len..end)?;

    for (out, value) in tail.chunks_exact_mut(8).zip(sample) {
        out.copy_from_slice(&value.to_be_bytes());
    }

    buf[flag] |= 2;
    Some(end)
}

#[cfg(test)]
mod tests {
    use super::*;
    extern crate std;
    use std::boxed::Box;

    fn event(n: u64) -> Event {
        Event { offset: n, ..Event::EMPTY }
    }

    #[test]
    fn full_ring_drops_and_recovers() {
        let r = Box::new(Ring::new());
        for i in 0..CAPACITY as u64 + 5 {
            r.push(event(i));
        }
        assert_eq!(r.dropped(), 5);
        for i in 0..CAPACITY as u64 {
            assert_eq!(r.pop().unwrap().offset, i);
        }
        assert!(r.pop().is_none());
        r.push(event(9));
        assert_eq!(r.pop().unwrap().offset, 9);
        r.lose(3);
        assert_eq!(r.dropped(), 8);
    }

    #[test]
    fn every_event_is_delivered_or_counted() {
        let r = Box::new(Ring::new());
        let done = AtomicUsize::new(0);
        let mut got = 0u64;
        std::thread::scope(|s| {
            for _ in 0..5 {
                s.spawn(|| {
                    for i in 0..50_000 {
                        r.push(event(i));
                    }
                    done.fetch_add(1, Ordering::Release);
                });
            }
            loop {
                let finished = done.load(Ordering::Acquire) == 5;
                while r.pop().is_some() {
                    got += 1;
                }
                if finished {
                    break;
                }
            }
        });
        assert_eq!(got + r.dropped(), 250_000);
    }

    #[test]
    fn mts1_wire_contains_actual_start_and_end() {
        let mut buf=[0;RAW_RECORD_MAX];
        let event=Event { start_us:1000, end_us:1400, offset:262144,
            length:4096, volume:9, source:SOURCE_USB, ok:true, request_id:77,
            dispatch:DispatchTiming { queued_at_us:800, claimed_at_us:900,
                queued_windows:3, claimed_windows:2 }, ..Event::EMPTY };
        let n=raw_read(&mut buf,1,7,&event,b"data.pak").unwrap();
        assert_eq!(n,86);
        assert_eq!(buf[0],1);
        assert_eq!(&buf[1..9],&1u64.to_be_bytes());
        assert_eq!(&buf[9..17],&7u64.to_be_bytes());
        assert_eq!(&buf[17..25],&1000u64.to_be_bytes());
        assert_eq!(&buf[25..33],&1400u64.to_be_bytes());
        assert_eq!(&buf[78..86],b"data.pak");
    }

    #[test]
    fn mtl3_wire_layout() {
        let mut buf = [0; BODY_MAX];
        let event = Event {
            start_us: 4800,
            end_us: 5000,
            offset: 262144,
            length: 262144,
            latency_us: 200,
            volume: 9,
            source: SOURCE_USB,
            ok: true,
            request_id: 77,
            dispatch: DispatchTiming {
                queued_at_us: 4500,
                claimed_at_us: 4700,
                queued_windows: 3,
                claimed_windows: 2,
            },
        };

        let len = encode(
            &mut buf, &[42; 16], 123, 7, b"root", &[event],
            &mut |_, name| {
                name[..8].copy_from_slice(b"data.pak");
                Some(8)
            },
        ).unwrap();

        assert_eq!(&buf[..4], b"MTL3");
        assert_eq!(len, 113);
        assert_eq!(&buf[84..92], &77u64.to_be_bytes());
        assert_eq!(&buf[92..100], &4500u64.to_be_bytes());
        assert_eq!(&buf[100..108], &4700u64.to_be_bytes());
        assert_eq!(&buf[108..112], &[0, 3, 0, 2]);
        assert_eq!(buf[112], 0);

        let deep = append_meter(&mut buf, len, &[1; 7]).unwrap();
        assert_eq!(deep, len + METER_BYTES);
        assert_eq!(buf[112], 1);
    }

    #[test]
    fn data_wait_requires_real_demand() {
        assert!(all_workers_data_wait(2, 2, 0, 0, 3, 3));
        assert!(!all_workers_data_wait(2, 2, 0, 0, 0, 0));
        assert!(!all_workers_data_wait(2, 1, 0, 0, 3, 3));
        assert!(!all_workers_data_wait(2, 2, 0, 1, 3, 3));
        assert!(!all_workers_data_wait(2, 2, 1, 0, 3, 3));
        assert!(!all_workers_data_wait(2, 2, 0, 0, 3, 2));
        assert!(!all_workers_data_wait(0, 0, 0, 0, 3, 3));
    }

    #[test]
    fn data_wait_counts_wall_time_once() {
        let mut wait = DualWait::default();

        wait.begin(100_000);
        wait.begin(120_000);

        assert_eq!(wait.snapshot(150_000), (50, 1, true));

        wait.end(200_000);
        wait.end(300_000);

        assert_eq!(wait.snapshot(350_000), (100, 1, false));

        wait.begin(400_000);
        wait.end(450_000);

        assert_eq!(wait.snapshot(900_000), (150, 2, false));
    }

    #[test]
    fn single_wait_counts_worker_time() {
        reset_single_wait();
        assert_eq!(single_wait_snapshot(), (0, 0));

        record_single_wait(0, 100_000);
        record_single_wait(200_000, 100_000);
        assert_eq!(single_wait_snapshot(), (0, 0));

        record_single_wait(100_000, 125_000);
        record_single_wait(200_000, 250_000);
        assert_eq!(single_wait_snapshot(), (75, 2));

        reset_single_wait();
        assert_eq!(single_wait_snapshot(), (0, 0));
    }

    #[test]
    fn wait_extension_wire_layout() {
        for has_meter in [false, true] {
            let mut buf = [0; BODY_MAX];

            let base = encode(
                &mut buf, &[42; 16], 123, 0, b"root", &[],
                &mut |_, _| None,
            ).unwrap();

            let len = if has_meter {
                append_meter(&mut buf, base, &[1; 7]).unwrap()
            } else {
                base
            };

            let sample = [5000, 2, 100, 3, 1, 200, 4];

            let end = append_wait(
                &mut buf, len, has_meter, &sample
            ).unwrap();

            assert_eq!(end, len + WAIT_BYTES);
            assert_eq!(buf[base - 1], if has_meter { 3 } else { 2 });
            assert_eq!(&buf[len..len + 8], &5000u64.to_be_bytes());
        }
    }

    #[test]
    fn worst_case_batch_fits() {
        let mut events = [Event::EMPTY; BATCH];
        for (i, e) in events.iter_mut().enumerate() {
            e.volume = i as u16;
        }
        for root in [0usize, 200, 2000, 4000] {
            let n = batch_limit(root);
            let mut buf = [0; BODY_MAX];
            let path = [b'a'; 4000];
            let len = encode(&mut buf, &[0; 16], 1, 0, &path[..root], &events[..n], &mut |_, t| {
                t.fill(b'v');
                Some(NAME_MAX)
            });
            // A root leaving no room for one event disables the channel.
            if n != 0 {
                let deep = append_meter(
                    &mut buf, len.unwrap(), &[1; 7]
                ).unwrap();
                assert!(append_wait(
                    &mut buf, deep, true, &[1; WAIT_WORDS]
                ).is_some());
            }
        }
    }
}
