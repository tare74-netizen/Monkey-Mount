//! Pause handshake for the FREE USB reader. The reader looks at the gate only
//! between batches, so "parked" means all of its claimed windows completed.
use core::sync::atomic::{AtomicU32, Ordering};

const RUN: u32 = 0;
const PAUSE: u32 = 1;
const PARKED: u32 = 2;

pub(crate) struct UsbGate(AtomicU32);

#[allow(dead_code)] // request/parked/resume: the SSD Map Builder's side
impl UsbGate {
    pub(crate) const fn new() -> Self {
        Self(AtomicU32::new(RUN))
    }
    pub(crate) fn request(&self) {
        let _ = self.0.compare_exchange(RUN, PAUSE, Ordering::AcqRel, Ordering::Acquire);
    }
    pub(crate) fn resume(&self) {
        self.0.store(RUN, Ordering::Release);
    }
    pub(crate) fn pause_requested(&self) -> bool {
        self.0.load(Ordering::Acquire) == PAUSE
    }

    pub(crate) fn parked(&self) -> bool {
        self.0.load(Ordering::Acquire) == PARKED
    }
    pub(crate) fn running(&self) -> bool {
        self.0.load(Ordering::Acquire) == RUN
    }
    /// Reader side, between batches. True once, when it has just parked.
    pub(crate) fn acknowledge(&self) -> bool {
        self.0.compare_exchange(PAUSE, PARKED, Ordering::AcqRel, Ordering::Acquire).is_ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cancelled_pause_cannot_be_acknowledged_late() {
        let g = UsbGate::new();

        g.request();

        assert!(g.pause_requested());
        assert!(!g.parked());

        g.resume();

        assert!(!g.acknowledge());
        assert!(g.running());
        assert!(!g.parked());
    }

    #[test]
    fn parks_only_when_asked_and_resumes() {
        let g = UsbGate::new();
        assert!(g.running() && !g.acknowledge());
        g.request();
        assert!(!g.running() && !g.parked());
        assert!(g.acknowledge());
        g.request();
        assert!(g.parked() && !g.acknowledge());
        g.resume();
        assert!(g.running() && !g.parked());
    }
}
