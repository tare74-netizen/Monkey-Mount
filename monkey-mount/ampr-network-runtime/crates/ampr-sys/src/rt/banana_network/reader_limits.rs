use core::sync::atomic::{AtomicU32, Ordering};

pub const MAX_READERS: u32 = 4;

pub struct ReaderLimits {
    packed: AtomicU32,
}

impl ReaderLimits {
    pub const fn new() -> Self {
        Self {
            packed: AtomicU32::new(4 | (4 << 8)),
        }
    }

    pub fn set(&self, lan: u32, ssd: u32) -> bool {
        if !(1..=MAX_READERS).contains(&lan)
            || !(1..=MAX_READERS).contains(&ssd)
        {
            return false;
        }

        self.packed.store(
            lan | (ssd << 8),
            Ordering::Release,
        );

        true
    }

    pub fn get(&self) -> (u32, u32) {
        let v = self.packed.load(Ordering::Acquire);
        (v & 255, (v >> 8) & 255)
    }

    pub fn lan_enabled(&self, lane: u32) -> bool {
        lane < self.get().0
    }

    pub fn ssd_enabled(&self, lane: u32) -> bool {
        lane < self.get().1
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults() {
        assert_eq!(ReaderLimits::new().get(), (4, 4));
    }

    #[test]
    fn independent_limits() {
        let r = ReaderLimits::new();

        for lan in 1..=4 {
            for ssd in 1..=4 {
                assert!(r.set(lan, ssd));
                assert_eq!(r.get(), (lan, ssd));

                for i in 0..4 {
                    assert_eq!(r.lan_enabled(i), i < lan);
                    assert_eq!(r.ssd_enabled(i), i < ssd);
                }
            }
        }
    }

    #[test]
    fn rejects_invalid_values() {
        let r = ReaderLimits::new();

        assert!(!r.set(0, 4));
        assert!(!r.set(5, 4));
        assert!(!r.set(4, 0));
        assert!(!r.set(4, 5));
        assert_eq!(r.get(), (4, 4));
    }
}
