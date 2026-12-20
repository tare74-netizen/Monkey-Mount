//! Optional pre-decode I/O counters. One non-blocking local datagram per
//! half second of activity. No files, heap, reporting thread or payload data.
use super::super::sys::monotonic_ns;
use core::sync::atomic::{AtomicU64, AtomicI32, Ordering::*};

static FD: AtomicI32 = AtomicI32::new(-1);
static LAST: AtomicU64 = AtomicU64::new(0);
static SESSION: AtomicU64 = AtomicU64::new(0);
static MODE: AtomicU64 = AtomicU64::new(0);
// completed bytes, reads, failures, active, read ns, queue ns, max ns, max active
static DATA: [[AtomicU64;8];2] = [const { [const { AtomicU64::new(0) };8] };2];

pub(super) fn start(mode:u8) {
    MODE.store(mode as u64,Relaxed);
    SESSION.store(monotonic_ns(),Relaxed);
    FD.store(super::conn::meter_socket(),Release);
}

pub(super) fn stop() {
    let fd=FD.swap(-1,AcqRel);
    if fd>=0 {unsafe {super::super::sys::real_physical_close(fd);}}
}

pub(crate) fn queued() -> u64 {
    if FD.load(Relaxed)<0 {0} else {monotonic_ns()}
}

pub(crate) fn begin(i:usize, queued:u64) -> u64 {
    if FD.load(Acquire)<0 {return 0}
    let now=monotonic_ns();
    if now==0 {return 0}
    let a=&DATA[i];
    let active=a[3].fetch_add(1,Relaxed)+1;
    a[7].fetch_max(active,Relaxed);
    if queued!=0 {a[5].fetch_add(now.saturating_sub(queued),Relaxed);}
    now
}

#[inline(never)]
pub(crate) fn end(i:usize,start:u64,ok:bool,bytes:usize) {
    if start==0 {return}
    let now=monotonic_ns();
    let a=&DATA[i];
    a[3].fetch_sub(1,Relaxed);
    let elapsed=now.saturating_sub(start);
    a[4].fetch_add(elapsed,Relaxed);
    a[6].fetch_max(elapsed,Relaxed);
    if ok {
        a[0].fetch_add(bytes as u64,Relaxed);
        a[1].fetch_add(1,Relaxed);
    } else {a[2].fetch_add(1,Relaxed);}
    let last=LAST.load(Relaxed);
    if last!=0 && now.saturating_sub(last)<500_000_000 {return}
    if LAST.compare_exchange(last,now,Relaxed,Relaxed).is_err(){return}
    publish(now);
}

#[inline(never)]
fn publish(now:u64) {
    let mut packet=[0u8;160];
    packet[..8].copy_from_slice(b"MMIO0001");
    packet[8..16].copy_from_slice(&SESSION.load(Relaxed).to_le_bytes());
    packet[16..24].copy_from_slice(&now.to_le_bytes());
    packet[24..32].copy_from_slice(&MODE.load(Relaxed).to_le_bytes());
    for (dst,c) in packet[32..].chunks_exact_mut(8).zip(DATA.iter().flatten()) {
        dst.copy_from_slice(&c.load(Relaxed).to_le_bytes());
    }
    super::conn::meter_send(FD.load(Acquire),&packet);
}
