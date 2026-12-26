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
const EVENT_BYTES: usize = 28;
const HEAD_BYTES: usize = 40;
/// Meter counters appended by DEEP LEARN: seven u64 after the events.
pub(crate) const METER_BYTES: usize = 56;

#[derive(Clone, Copy)]
pub(crate) struct Event {
    pub end_us: u64,
    pub offset: u64,
    pub length: u32,
    pub latency_us: u32,
    pub volume: u16,
    pub source: u8,
    pub ok: bool,
}
impl Event {
    pub(crate) const EMPTY: Self =
        Self { end_us: 0, offset: 0, length: 0, latency_us: 0, volume: 0, source: 0, ok: false };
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

/// Largest batch that fits one request whatever volumes it names.
pub(crate) fn batch_limit(root_len: usize) -> usize {
    (BODY_MAX.saturating_sub(HEAD_BYTES + 1 + root_len + METER_BYTES) / (EVENT_BYTES + 3 + NAME_MAX)).min(BATCH)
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

/// "MTL1" archive[16] session u64 dropped u64 root_len u16 count u16 root,
/// nvol u8 {volume u16, len u8, name}, then 28-byte events. Big endian.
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
    o.put(b"MTL1")?;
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
    }
    Some(o.len)
}

/// Turns an encoded "MTL1" batch into "MTL2" carrying the meter's cumulative
/// counters: usb bytes, lan bytes, reads, micros, peak us, slow reads, errors.
pub(crate) fn append_meter(buf: &mut [u8; BODY_MAX], len: usize, meter: &[u64; 7]) -> Option<usize> {
    let tail = buf.get_mut(len..len.checked_add(METER_BYTES)?)?;
    for (out, value) in tail.chunks_exact_mut(8).zip(meter) {
        out.copy_from_slice(&value.to_be_bytes());
    }
    buf[..4].copy_from_slice(b"MTL2");
    Some(len + METER_BYTES)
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
            assert!(n == 0 || append_meter(&mut buf, len.unwrap(), &[1; 7]).is_some());
        }
    }
}
