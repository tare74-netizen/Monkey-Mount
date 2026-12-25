//! Dual reader settings. Staged by the manager as /app0/banana-dual.conf and
//! read once per mount; never consulted in Single mode.
use super::free_adaptive::FreeSettings;

#[derive(Clone, Copy)]
pub struct DualConfig {
    pub free: bool,
    pub lan_lanes: u32,
    pub meter: bool,
    /// Read metadata to the Network Server: 0 off, 1 LEARN, 2 DEEP LEARN.
    pub telemetry: u8,
    /// Serve and build the SSD block map, within `ssd_mib`.
    pub ssd: bool,
    pub ssd_mib: u32,
    pub usb: FreeSettings,
}

impl DualConfig {
    /// DEEP LEARN needs the meter's counters even when its page is off.
    pub fn metering(&self) -> bool {
        self.meter || self.telemetry == 2
    }
    pub fn defaults() -> Self {
        Self { free: true, lan_lanes: 4, meter: false, telemetry: 0, ssd: false, ssd_mib: 1024, usb: FreeSettings::default() }
    }

    /// `key=value` lines. Any unknown key or bad value rejects the whole file.
    pub fn parse(text: &[u8]) -> Option<Self> {
        let mut c = Self::defaults();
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
                "meter" => c.meter = flag()?,
                "telemetry" => c.telemetry = u8::try_from(n).ok().filter(|v| *v <= 2)?,
                "ssd" => c.ssd = flag()?,
                "ssd_mib" => c.ssd_mib = u32::try_from(n).ok().filter(|v| (64..=16384).contains(v))?,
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
        c.usb.valid().then_some(c)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_and_overrides() {
        let d = DualConfig::parse(b"").unwrap();
        assert!(d.free && !d.meter && d.lan_lanes == 4 && d.usb.initial_bytes == 2 << 20);
        let c = DualConfig::parse(b"free=0\nlanes=1\nmeter=1\nadaptive=0\ninitial=8388608\n").unwrap();
        assert!(!c.free && c.meter && c.lan_lanes == 1 && !c.usb.adaptive);
        assert_eq!(c.usb.initial_bytes, 8 << 20);
    }

    #[test]
    fn rejects_bad_values() {
        for bad in [&b"lanes=0"[..], b"lanes=5", b"free=2", b"min=8388608", b"fill=0", b"grow_ms=40", b"x=1"] {
            assert!(DualConfig::parse(bad).is_none());
        }
    }
}
