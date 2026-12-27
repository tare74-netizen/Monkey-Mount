//! Exclusive USB reader parking.
//!
//! The SSD builder and runtime Single mode are independent owners.
//! Only the USB reader acknowledges parking, between completed batches.
use core::sync::atomic::{AtomicU32, Ordering};

const RUN: u32 = 0;
const BUILD_PAUSE: u32 = 1;
const BUILD_PARKED: u32 = 2;
const MODE_PAUSE: u32 = 3;
const MODE_PARKED: u32 = 4;

pub(crate) struct UsbGate(AtomicU32);

#[allow(dead_code)]
impl UsbGate {
    pub(crate) const fn new() -> Self {
        Self(AtomicU32::new(RUN))
    }

    fn acquire(&self, requested: u32) -> bool {
        self.0.compare_exchange(
            RUN,
            requested,
            Ordering::AcqRel,
            Ordering::Acquire,
        ).is_ok()
    }

    fn release(&self, requested: u32, parked: u32) -> bool {
        let mut current = self.0.load(Ordering::Acquire);

        loop {
            if current != requested && current != parked {
                return false;
            }

            match self.0.compare_exchange(
                current,
                RUN,
                Ordering::AcqRel,
                Ordering::Acquire,
            ) {
                Ok(_) => return true,
                Err(actual) => current = actual,
            }
        }
    }

    /// SSD builder ownership.
    pub(crate) fn request(&self) -> bool {
        self.acquire(BUILD_PAUSE)
    }

    pub(crate) fn resume(&self) -> bool {
        self.release(BUILD_PAUSE, BUILD_PARKED)
    }

    pub(crate) fn parked(&self) -> bool {
        self.0.load(Ordering::Acquire) == BUILD_PARKED
    }

    /// Server-selected runtime Single ownership.
    pub(crate) fn request_mode(&self) -> bool {
        self.acquire(MODE_PAUSE)
    }

    pub(crate) fn resume_mode(&self) -> bool {
        self.release(MODE_PAUSE, MODE_PARKED)
    }

    pub(crate) fn mode_parked(&self) -> bool {
        self.0.load(Ordering::Acquire) == MODE_PARKED
    }

    pub(crate) fn pause_requested(&self) -> bool {
        matches!(
            self.0.load(Ordering::Acquire),
            BUILD_PAUSE | MODE_PAUSE
        )
    }

    pub(crate) fn running(&self) -> bool {
        self.0.load(Ordering::Acquire) == RUN
    }

    /// USB reader only: no outstanding claimed batch at this point.
    pub(crate) fn acknowledge(&self) -> bool {
        let requested = self.0.load(Ordering::Acquire);

        let parked = match requested {
            BUILD_PAUSE => BUILD_PARKED,
            MODE_PAUSE => MODE_PARKED,
            _ => return false,
        };

        self.0.compare_exchange(
            requested,
            parked,
            Ordering::AcqRel,
            Ordering::Acquire,
        ).is_ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cancelled_pause_cannot_be_acknowledged_late() {
        let g = UsbGate::new();

        assert!(g.request());
        assert!(g.pause_requested());
        assert!(!g.parked());

        assert!(g.resume());
        assert!(!g.acknowledge());
        assert!(g.running());
        assert!(!g.parked());
    }

    #[test]
    fn parks_only_when_asked_and_resumes() {
        let g = UsbGate::new();

        assert!(g.running());
        assert!(!g.acknowledge());

        assert!(g.request());
        assert!(!g.running());
        assert!(!g.parked());

        assert!(g.acknowledge());
        assert!(!g.request());
        assert!(g.parked());
        assert!(!g.acknowledge());

        assert!(g.resume());
        assert!(g.running());
    }

    #[test]
    fn runtime_single_waits_for_usb_batch_completion() {
        let g = UsbGate::new();

        assert!(g.request_mode());
        assert!(!g.running());
        assert!(g.pause_requested());
        assert!(!g.mode_parked());

        assert!(g.acknowledge());
        assert!(g.mode_parked());
        assert!(!g.parked());

        assert!(g.resume_mode());
        assert!(g.running());
    }

    #[test]
    fn runtime_single_cannot_steal_builder_reservation() {
        let g = UsbGate::new();

        assert!(g.request());
        assert!(!g.request_mode());
        assert!(!g.resume_mode());

        assert!(g.acknowledge());
        assert!(g.parked());

        assert!(!g.request_mode());
        assert!(!g.resume_mode());
        assert!(g.parked());

        assert!(g.resume());
        assert!(g.running());
    }

    #[test]
    fn builder_cannot_steal_runtime_single_reservation() {
        let g = UsbGate::new();

        assert!(g.request_mode());

        assert!(!g.request());
        assert!(!g.resume());

        assert!(g.acknowledge());
        assert!(g.mode_parked());

        assert!(!g.request());
        assert!(!g.resume());
        assert!(g.mode_parked());

        assert!(g.resume_mode());
        assert!(g.running());
    }

    #[test]
    fn expired_mode_request_cannot_park_later() {
        let g = UsbGate::new();

        assert!(g.request_mode());
        assert!(g.resume_mode());

        assert!(!g.acknowledge());
        assert!(g.running());
    }

    #[test]
    fn repeated_restoration_is_harmless() {
        let g = UsbGate::new();

        assert!(g.request_mode());
        assert!(g.acknowledge());

        assert!(g.resume_mode());
        assert!(!g.resume_mode());
        assert!(g.running());

        assert!(g.request());
        assert!(!g.resume_mode());

        assert!(g.acknowledge());
        assert!(g.parked());
    }
}
