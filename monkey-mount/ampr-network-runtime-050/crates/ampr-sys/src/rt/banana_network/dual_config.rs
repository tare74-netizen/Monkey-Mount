//! Dual reader settings. Staged by the manager as /app0/banana-dual.conf and
//! read once per mount; shared by Single and Dual readers.
use super::free_adaptive::FreeSettings;

#[derive(Clone, Copy)]
pub struct DualConfig {
    pub free: bool,
    pub lan_lanes: u32,
    pub lan_batch_mib:u32,
    pub lan_batch_windows:u32,
    pub ssd_lanes: u32,
    pub usb_reader: bool,
    pub usb_lanes: u32,
    pub usb_batch_windows: u32,
    pub free_windows: u32,
    pub decoded_cache_mib: u32,
    pub cpu_affinity: u8,
    pub thread_priority: u8,
    pub meter: bool,
    /// Read metadata to the Network Server: 0 off, 1 LEARN, 2 DEEP LEARN.
    pub telemetry: u8,
    /// Serve the SSD block map when enabled.
    pub ssd: bool,
    /// Legacy configuration bit retained for compatibility; always false.
    pub ssd_update_during_game: bool,
    /// Initial target; retains the legacy capacity setting name.
    pub ssd_mib: u32,
    pub ssd_min_mib: u32,
    pub ssd_max_mib: u32,
    pub usb: FreeSettings,
    pub usb2: FreeSettings,
    pub usb2_reader: bool,
    pub usb2_lanes: u32,
    pub usb2_batch_windows: u32,
}

impl DualConfig {
    // The shared pool follows the largest configured window count, not the sum.
    pub fn window_goal(&self) -> usize {
        if self.free_windows != 0 { return self.free_windows as usize; }
        let mut n = self.lan_batch_windows;
        if self.usb_reader { n = n.max(self.usb_batch_windows); }
        if self.usb2_reader { n = n.max(self.usb2_batch_windows); }
        match n { 0..=12 => 12, 13..=16 => 16, 17..=24 => 24, _ => 32 }
    }

    /// DEEP LEARN needs the meter's counters even when its page is off.
    pub fn metering(&self) -> bool {
        self.meter || self.telemetry == 2
    }
    pub fn decode_mask(&self, inherited: u64) -> Option<u64> {
        let group = match self.cpu_affinity {
            1 => 0x3f,
            2 => 0x1f00,
            _ => return None,
        };
        let mask = group & inherited;
        (mask != 0 && mask != inherited).then_some(mask)
    }

    pub fn decode_priority(&self) -> Option<i32> {
        match self.thread_priority { 1 => Some(384), 2 => Some(256), _ => None }
    }

    pub fn defaults() -> Self {
        Self { free: true, lan_lanes: 4, lan_batch_mib:1,lan_batch_windows:1,ssd_lanes: 4, usb_reader: false, usb_lanes: 1, usb_batch_windows:8, free_windows: 12, decoded_cache_mib: 0, cpu_affinity: 0, thread_priority: 0, meter: false, telemetry: 0, ssd: false, ssd_update_during_game: false, ssd_mib: 32768, ssd_min_mib: 20480, ssd_max_mib: 40960, usb: FreeSettings::default(), usb2: FreeSettings::default(), usb2_reader:true, usb2_lanes:2, usb2_batch_windows:8 }
    }

    /// Configured minimum, initial target and maximum in MiB.
    pub fn ssd_bounds(&self) -> (u32, u32, u32) {
        (self.ssd_min_mib, self.ssd_mib, self.ssd_max_mib)
    }

    /// `key=value` lines. Any unknown key or bad value rejects the whole file.
    pub fn parse(text: &[u8]) -> Option<Self> {
        let mut c = Self::defaults();
        let mut explicit_target = false;
        let mut ssd_min = None;
        let mut ssd_max = None;
        for line in core::str::from_utf8(text).ok()?.lines() {
            if line.trim().is_empty() {
                continue;
            }
            let (key, value) = line.split_once('=')?;
            let n: u64 = value.trim().parse().ok()?;
            let flag = || match n {
                0 => Some(false),
                1 => Some(true),
                _ => None,
            };
            match key.trim() {
                "free" => c.free = flag()?,
                "lanes" => c.lan_lanes = u32::try_from(n).ok().filter(|v| (1..=4).contains(v))?,
                "lan_batch_mib" => c.lan_batch_mib=u32::try_from(n).ok().filter(|v|matches!(*v,1|2|4))?,
                "lan_batch_windows" => c.lan_batch_windows=u32::try_from(n).ok().filter(|v|matches!(*v,1|2|4|8|16|32))?,
                "ssd_lanes" => c.ssd_lanes = u32::try_from(n).ok().filter(|v| (1..=4).contains(v))?,
                "usb_reader" => c.usb_reader = flag()?,
                "usb_lanes" => c.usb_lanes = u32::try_from(n).ok().filter(|v| (1..=4).contains(v))?,
                "usb_batch_windows" => c.usb_batch_windows = u32::try_from(n).ok().filter(|v| matches!(*v,1|2|4|8|12|16|20|24|28|32))?,
                "usb2_reader" => c.usb2_reader = flag()?,
                "usb2_lanes" => c.usb2_lanes = u32::try_from(n).ok().filter(|v| (1..=4).contains(v))?,
                "usb2_batch_windows" => c.usb2_batch_windows = u32::try_from(n).ok().filter(|v| matches!(*v,1|2|4|8|12|16|20|24|28|32))?,
                "usb2_adaptive" => c.usb2.adaptive = flag()?,
                "usb2_initial" => c.usb2.initial_bytes = u32::try_from(n).ok()?,
                "usb2_min" => c.usb2.min_bytes = u32::try_from(n).ok()?,
                "usb2_max" => c.usb2.max_bytes = u32::try_from(n).ok()?,
                "usb2_grow_ms" => c.usb2.grow_ns = n.checked_mul(1_000_000)?,
                "usb2_shrink_ms" => c.usb2.shrink_ns = n.checked_mul(1_000_000)?,
                "usb2_fill" => c.usb2.fill_percent = u32::try_from(n).ok()?,
                "usb2_gap_mib" => c.usb2.seek_gap_bytes = n.checked_mul(1 << 20)?,
                "decoded_cache_mib" => c.decoded_cache_mib = u32::try_from(n).ok().filter(|v| matches!(*v,0|24|32|36|40|44))?,
                "free_windows" => c.free_windows = u32::try_from(n).ok().filter(|v| matches!(*v,0|12|16|24|32))?,
                "cpu_affinity" => c.cpu_affinity = u8::try_from(n).ok().filter(|v| *v <= 2)?,
                "thread_priority" => c.thread_priority = u8::try_from(n).ok().filter(|v| *v <= 2)?,
                "meter" => c.meter = flag()?,
                "telemetry" => c.telemetry = u8::try_from(n).ok().filter(|v| *v <= 2)?,
                "ssd" => c.ssd = flag()?,
                "ssd_update" => { let _ = flag()?; c.ssd_update_during_game = false; },
                "ssd_mib" => {
                    explicit_target = true;
                    c.ssd_mib = u32::try_from(n).ok().filter(|v| (64..=40960).contains(v))?;
                }
                "ssd_min_mib" => {
                    ssd_min = Some(u32::try_from(n).ok().filter(|v| (64..=40960).contains(v))?);
                }
                "ssd_max_mib" => {
                    ssd_max = Some(u32::try_from(n).ok().filter(|v| (64..=40960).contains(v))?);
                }
                "adaptive" => c.usb.adaptive = flag()?,
                "initial" => c.usb.initial_bytes = u32::try_from(n).ok()?,
                "min" => c.usb.min_bytes = u32::try_from(n).ok()?,
                "max" => c.usb.max_bytes = u32::try_from(n).ok()?,
                "grow_ms" => c.usb.grow_ns = n.checked_mul(1_000_000)?,
                "shrink_ms" => c.usb.shrink_ns = n.checked_mul(1_000_000)?,
                "fill" => c.usb.fill_percent = u32::try_from(n).ok()?,
                "gap_mib" => c.usb.seek_gap_bytes = n.checked_mul(1 << 20)?,
                _ => return None,
            }
        }
        // Old configurations remain fixed at their chosen capacity.
        c.ssd_min_mib = ssd_min.unwrap_or(if explicit_target { c.ssd_mib } else { c.ssd_min_mib });
        c.ssd_max_mib = ssd_max.unwrap_or(if explicit_target { c.ssd_mib } else { c.ssd_max_mib });

        if c.ssd_min_mib > c.ssd_mib || c.ssd_mib > c.ssd_max_mib {
            return None;
        }

        (c.usb.valid() && c.usb2.valid()).then_some(c)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn free_window_profiles() {
        let mut c = DualConfig::parse(b"lanes=2").unwrap();
        assert_eq!(c.window_goal(),12);
        assert_eq!(c.decoded_cache_mib, 0);
        assert!(DualConfig::parse(b"decoded_cache_mib=28").is_none());
        assert_eq!(DualConfig::parse(b"decoded_cache_mib=36").unwrap().decoded_cache_mib,36);
        assert!(DualConfig::parse(b"free_windows=33").is_none());
        c = DualConfig::parse(b"free_windows=0").unwrap();
        c.usb_reader = true;
        for (n,want) in [(1,12),(12,12),(16,16),(20,24),(24,24),(28,32),(32,32)] {
            c.usb_batch_windows=n;
            assert_eq!(c.window_goal(),want);
        }
        c.usb_reader=false;
        assert_eq!(c.window_goal(),12);
        c.usb2_reader=true;
        c.usb2_batch_windows=32;
        assert_eq!(c.window_goal(),32);
        for n in [12,16,24,32] {
            c.free_windows=n;
            assert_eq!(c.window_goal(),n as usize);
        }
    }

    #[test]
    fn cpu_modes() {
        let a = DualConfig::parse(b"lanes=2").unwrap();
        assert_eq!(a.decode_mask(0xffff), None);
        assert_eq!(a.decode_priority(), None);
        let b = DualConfig::parse(b"cpu_affinity=1\nthread_priority=2").unwrap();
        assert_eq!(b.decode_mask(0xff), Some(0x3f));
        assert_eq!(b.decode_priority(), Some(256));
        let c = DualConfig::parse(b"cpu_affinity=2\nthread_priority=1").unwrap();
        assert_eq!(c.decode_mask(0x3f), None);
        assert_eq!(c.decode_mask(0xffff), Some(0x1f00));
        assert_eq!(c.decode_priority(), Some(384));
        assert!(DualConfig::parse(b"cpu_affinity=3").is_none());
        assert!(DualConfig::parse(b"thread_priority=256").is_none());
    }

    #[test]
    fn reader_lane_settings() {
        let d = DualConfig::defaults();
        assert_eq!(d.lan_lanes, 4);
        assert_eq!(d.ssd_lanes, 4);
        assert!(!d.usb_reader);
        assert_eq!(d.usb_lanes, 1);
        assert_eq!(DualConfig::parse(b"usb_lanes=4").unwrap().usb_lanes, 4);
        assert!(DualConfig::parse(b"usb_lanes=5").is_none());
        assert!(DualConfig::parse(b"usb_reader=1").unwrap().usb_reader);
        assert!(DualConfig::parse(b"usb_reader=2").is_none());

        for lan in 1..=4 {
            for ssd in 1..=4 {
                let text = std::format!(
                    "lanes={}\nssd_lanes={}\n",
                    lan, ssd
                );
                let c = DualConfig::parse(text.as_bytes()).unwrap();
                assert_eq!(c.lan_lanes, lan);
                assert_eq!(c.ssd_lanes, ssd);
            }
        }

        assert!(DualConfig::parse(b"ssd_lanes=0").is_none());
        assert!(DualConfig::parse(b"ssd_lanes=5").is_none());
    }

    #[test]
    fn defaults_and_overrides() {
        let d = DualConfig::parse(b"").unwrap();
        assert!(d.free && !d.meter && d.lan_lanes == 4 && d.usb.initial_bytes == 2 << 20);
        let c = DualConfig::parse(b"free=0\nlanes=1\nmeter=1\nadaptive=0\ninitial=8388608\n").unwrap();
        assert!(!c.free && c.meter && c.lan_lanes == 1 && !c.usb.adaptive);
        assert_eq!(c.usb.initial_bytes, 8 << 20);
    }

    #[test]
    fn legacy_ssd_capacity_remains_fixed() {
        let c = DualConfig::parse(b"ssd=1\nssd_mib=8192\n").unwrap();
        assert_eq!(c.ssd_bounds(), (8192, 8192, 8192));
        assert_eq!(DualConfig::defaults().ssd_bounds(), (20480, 32768, 40960));
    }

    #[test]
    fn explicit_ssd_bounds_are_order_independent() {
        let c = DualConfig::parse(
            b"ssd_max_mib=8192\nssd_min_mib=512\nssd=1\nssd_mib=2048\n"
        ).unwrap();

        assert!(c.ssd);
        assert_eq!(c.ssd_bounds(), (512, 2048, 8192));
    }

    #[test]
    fn rejects_invalid_ssd_bounds() {
        for bad in [
            &b"ssd_min_mib=2048\nssd_mib=1024\n"[..],
            b"ssd_max_mib=512\nssd_mib=1024\n",
            b"ssd_min_mib=63\n",
            b"ssd_max_mib=40961\n",
            b"ssd_min_mib=4294967296\n",
        ] {
            assert!(DualConfig::parse(bad).is_none());
        }
    }

    #[test]
    fn legacy_live_ssd_update_is_accepted_but_never_enabled() {
        let legacy = DualConfig::parse(b"ssd=1\nssd_mib=1024\n").unwrap();

        assert!(!legacy.ssd_update_during_game);

        let outside = DualConfig::parse(b"ssd=1\nssd_update=0\n").unwrap();

        assert!(!outside.ssd_update_during_game);

        let during = DualConfig::parse(b"ssd=1\nssd_update=1\n").unwrap();

        assert!(!during.ssd_update_during_game);

        assert!(DualConfig::parse(b"ssd_update=2\n").is_none());
    }

    #[test]
    fn enlarged_usb_settings() {
        let c = DualConfig::parse(b"min=12582912\ninitial=25165824\nmax=33554432\nusb_batch_windows=24\n").unwrap();
        assert_eq!(c.usb_batch_windows,24);
        let short=DualConfig::parse(b"usb_batch_windows=1\nusb2_batch_windows=2").unwrap();
        assert_eq!((short.usb_batch_windows,short.usb2_batch_windows),(1,2));
        assert!(DualConfig::parse(b"usb2_batch_windows=3").is_none());
        assert_eq!(c.usb.initial_bytes,24<<20);
        for bad in [&b"max=31457280"[..], b"usb_batch_windows=33", b"usb_batch_windows=6"] {
            assert!(DualConfig::parse(bad).is_none());
        }
    }

    #[test]
    fn rejects_bad_values() {
        for bad in [&b"lanes=0"[..], b"lanes=5", b"free=2", b"min=8388608", b"fill=0", b"grow_ms=40", b"x=1"] {
            assert!(DualConfig::parse(bad).is_none());
        }
    }
}
