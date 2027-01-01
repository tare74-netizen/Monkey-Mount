const MIB: u32 = 1024 * 1024;
const TARGETS: [u32; 10] = [MIB, 2*MIB, 4*MIB, 8*MIB, 12*MIB, 16*MIB, 20*MIB, 24*MIB, 28*MIB, 32*MIB];

#[derive(Clone, Copy)]
pub struct FreeSettings {
    pub initial_bytes: u32,
    pub min_bytes: u32,
    pub max_bytes: u32,
    pub shrink_ns: u64,
    pub grow_ns: u64,
    pub fill_percent: u32,
    pub seek_gap_bytes: u64,
    pub adaptive: bool,
}

impl Default for FreeSettings {
    fn default() -> Self {
        Self {
            initial_bytes: 2 * MIB,
            min_bytes: MIB,
            max_bytes: 8 * MIB,
            shrink_ns: 30_000_000,
            grow_ns: 18_000_000,
            fill_percent: 75,
            seek_gap_bytes: 32 * MIB as u64,
            adaptive: true,
        }
    }
}

impl FreeSettings {
    pub fn valid(&self) -> bool {
        [self.min_bytes, self.initial_bytes, self.max_bytes]
            .iter()
            .all(|v| TARGETS.contains(v))
            && self.min_bytes <= self.initial_bytes
            && self.initial_bytes <= self.max_bytes
            && self.grow_ns > 0
            && self.grow_ns < self.shrink_ns
            && (1..=100).contains(&self.fill_percent)
    }
}

pub struct UsbAdaptive {
    settings: FreeSettings,
    limit: u32,
    previous: Option<(u16, u64)>,
}

impl UsbAdaptive {
    pub fn new(settings: FreeSettings) -> Option<Self> {
        if !settings.valid() {
            return None;
        }
        Some(Self {
            limit: settings.initial_bytes,
            settings,
            previous: None,
        })
    }

    pub fn limit(&self) -> u32 {
        self.limit
    }

    pub fn before_read(&mut self, volume: u16, offset: u64) {
        if !self.settings.adaptive {
            return;
        }

        if let Some((prev_volume, prev_end)) = self.previous {
            if prev_volume != volume
                || offset < prev_end
                || offset.saturating_sub(prev_end)
                    > self.settings.seek_gap_bytes
            {
                self.limit = self.settings.min_bytes;
            }
        }
    }

    pub fn completed(
        &mut self,
        volume: u16,
        end: u64,
        bytes: u32,
        elapsed_ns: u64,
    ) {
        self.previous = Some((volume, end));

        if !self.settings.adaptive {
            return;
        }

        if elapsed_ns > self.settings.shrink_ns {
            self.limit = TARGETS.iter().rev().copied()
                .find(|&n| n <= self.limit / 2 && n >= self.settings.min_bytes)
                .unwrap_or(self.settings.min_bytes);
        } else if elapsed_ns < self.settings.grow_ns
            && u64::from(bytes) * 100
                >= u64::from(self.limit)
                    * u64::from(self.settings.fill_percent)
        {
            self.limit = TARGETS.iter().rev().copied()
                .find(|&n| n <= self.limit.saturating_mul(2).min(self.settings.max_bytes))
                .unwrap_or(self.settings.min_bytes);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn adaptive() -> UsbAdaptive {
        UsbAdaptive::new(FreeSettings::default()).unwrap()
    }

    #[test]
    fn benchmark_defaults() {
        assert_eq!(adaptive().limit(), 2 * MIB);
    }

    #[test]
    fn grows_to_cap() {
        let mut a = adaptive();
        for _ in 0..10 {
            a.completed(0, 0, a.limit(), 10_000_000);
        }
        assert_eq!(a.limit(), 8 * MIB);
    }

    #[test]
    fn shrinks_to_floor() {
        let mut a = adaptive();
        for _ in 0..10 {
            a.completed(0, 0, a.limit(), 31_000_000);
        }
        assert_eq!(a.limit(), MIB);
    }

    #[test]
    fn insufficient_fill_does_not_grow() {
        let mut a = adaptive();
        a.completed(0, 0, MIB, 10_000_000);
        assert_eq!(a.limit(), 2 * MIB);
    }

    #[test]
    fn discontinuity_resets_limit() {
        let mut a = adaptive();
        a.completed(0, 2 * MIB as u64, 2 * MIB, 10_000_000);
        assert_eq!(a.limit(), 4 * MIB);
        a.before_read(1, 0);
        assert_eq!(a.limit(), MIB);
    }

    #[test]
    fn disabled_adaptive_stays_fixed() {
        let settings = FreeSettings {
            adaptive: false,
            ..FreeSettings::default()
        };
        let mut a = UsbAdaptive::new(settings).unwrap();
        a.completed(0, 0, 2 * MIB, 10_000_000);
        a.before_read(1, 0);
        assert_eq!(a.limit(), 2 * MIB);
    }

    #[test]
    fn enlarged_targets_step_and_bound() {
        let settings = FreeSettings { initial_bytes: 8*MIB, max_bytes:32*MIB, ..FreeSettings::default() };
        let mut a = UsbAdaptive::new(settings).unwrap();
        for n in [16,32] {
            a.completed(0,0,a.limit(),10_000_000);
            assert_eq!(a.limit(),n*MIB);
        }
        a.completed(0,0,a.limit(),31_000_000);
        assert_eq!(a.limit(),16*MIB);
        let mut a = UsbAdaptive::new(FreeSettings { initial_bytes:24*MIB, ..settings }).unwrap();
        a.completed(0,0,a.limit(),31_000_000);
        assert_eq!(a.limit(),12*MIB);
        let fixed = FreeSettings { initial_bytes:24*MIB, adaptive:false, ..settings };
        assert_eq!(UsbAdaptive::new(fixed).unwrap().limit(),24*MIB);
        let bad = FreeSettings { max_bytes:30*MIB, ..settings };
        assert!(UsbAdaptive::new(bad).is_none());
    }

    #[test]
    fn invalid_settings_rejected() {
        let settings = FreeSettings {
            min_bytes: 8 * MIB,
            ..FreeSettings::default()
        };
        assert!(UsbAdaptive::new(settings).is_none());
    }
}
