//! Source-role policy for the shared FREE queue. No physical I/O here.
//!
//! USB slot identities are assigned by the verified source registry, not
//! inferred from media type. An internal SSD is the only cache destination.
//! LAN is the recovery source and is not disabled by these role settings.

use core::sync::atomic::{AtomicU64, Ordering};

pub const USB_SLOTS: usize = 8;
pub const MAX_READERS: u8 = 4;
const SSD_BIT: u64 = 1 << (USB_SLOTS * 4);
const VALID_BITS: u64 = SSD_BIT | (SSD_BIT - 1);

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct UsbRole {
    pub reader: bool,
    pub filler: bool,
    pub lanes: u8,
}

impl UsbRole {
    pub const OFF: Self = Self { reader: false, filler: false, lanes: 1 };

    pub const fn valid(self) -> bool {
        self.lanes >= 1 && self.lanes <= MAX_READERS
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct SourceSettings {
    pub usb: [UsbRole; USB_SLOTS],
    pub ssd_assist: bool,
}

impl SourceSettings {
    pub const OFF: Self = Self {
        usb: [UsbRole::OFF; USB_SLOTS],
        ssd_assist: false,
    };

    // Preserve the existing single USB filler-only behavior on upgrade.
    // The slot refers to the verified registry slot, not a drive letter.
    pub fn from_legacy(ssd_assist: bool, update_during_game: bool) -> Self {
        let mut settings = Self::OFF;
        settings.ssd_assist = ssd_assist;
        settings.usb[0].filler = update_during_game;
        settings
    }

    fn encode(self) -> Option<u64> {
        let mut value = if self.ssd_assist { SSD_BIT } else { 0 };
        for (slot, role) in self.usb.iter().copied().enumerate() {
            if !role.valid() {
                return None;
            }
            let flags = (role.reader as u64)
                | ((role.filler as u64) << 1)
                | (((role.lanes - 1) as u64) << 2);
            value |= flags << (slot * 4);
        }
        Some(value)
    }

    fn decode(value: u64) -> Option<Self> {
        if value & !VALID_BITS != 0 {
            return None;
        }
        let mut settings = Self::OFF;
        settings.ssd_assist = value & SSD_BIT != 0;
        for (slot, role) in settings.usb.iter_mut().enumerate() {
            let flags = (value >> (slot * 4)) & 15;
            *role = UsbRole {
                reader: flags & 1 != 0,
                filler: flags & 2 != 0,
                lanes: ((flags >> 2) as u8) + 1,
            };
        }
        Some(settings)
    }

    /// The caller supplies verified source availability and actual worker
    /// capacity. A requested role cannot manufacture a missing worker.
    pub fn effective_usb_readers(
        self, slot: usize, verified_source: bool, available_workers: u8,
    ) -> u8 {
        if !verified_source {
            return 0;
        }
        match self.usb.get(slot) {
            Some(role) if role.reader => role.lanes.min(available_workers),
            _ => 0,
        }
    }

    pub fn effective_ssd_readers(
        self, cache_ready: bool, requested: u8, available_workers: u8,
    ) -> u8 {
        if self.ssd_assist && cache_ready {
            requested.min(MAX_READERS).min(available_workers)
        } else {
            0
        }
    }

    /// Role/availability gate only. Admission also requires the existing
    /// CONTROL reservation and a priority check under the source I/O lock.
    pub fn filler_enabled(
        self, slot: usize, verified_source: bool, internal_cache_writable: bool,
        worker_ready: bool,
    ) -> bool {
        self.ssd_assist
            && verified_source
            && internal_cache_writable
            && worker_ready
            && self.usb.get(slot).is_some_and(|role| role.filler)
    }
}

/// One coherent snapshot for all source roles and limits. Claim admission
/// and updates must still be serialized under PACK_M by integration code.
pub struct SourcePolicy {
    packed: AtomicU64,
}

impl SourcePolicy {
    pub const fn new() -> Self {
        Self { packed: AtomicU64::new(0) }
    }

    pub fn get(&self) -> SourceSettings {
        SourceSettings::decode(self.packed.load(Ordering::Acquire))
            .unwrap_or(SourceSettings::OFF)
    }

    pub fn set(&self, settings: SourceSettings) -> bool {
        let Some(value) = settings.encode() else { return false; };
        self.packed.store(value, Ordering::Release);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn legacy_defaults_keep_usb_reader_disabled() {
        let legacy = SourceSettings::from_legacy(true, true);
        assert!(!legacy.usb[0].reader);
        assert!(legacy.filler_enabled(0, true, true, true));
        assert_eq!(legacy.effective_usb_readers(0, true, 4), 0);
        assert!(!legacy.filler_enabled(1, true, true, true));
    }

    #[test]
    fn independent_roles_on_every_source() {
        let policy = SourcePolicy::new();
        for slot in 0..USB_SLOTS {
            for reader in [false, true] {
                for filler in [false, true] {
                    for lanes in 1..=MAX_READERS {
                        let mut settings = SourceSettings::OFF;
                        settings.ssd_assist = true;
                        settings.usb[slot] = UsbRole { reader, filler, lanes };
                        assert!(policy.set(settings));
                        assert_eq!(policy.get(), settings);
                        assert_eq!(settings.effective_usb_readers(slot, true, 4),
                            if reader { lanes } else { 0 });
                        assert_eq!(settings.filler_enabled(slot, true, true, true), filler);
                    }
                }
            }
        }
    }

    #[test]
    fn ssd_off_keeps_usb_reads_and_stops_all_filling() {
        let mut settings = SourceSettings::from_legacy(true, true);
        settings.usb[0].reader = true;
        settings.usb[0].lanes = 4;
        settings.ssd_assist = false;
        assert_eq!(settings.effective_usb_readers(0, true, 4), 4);
        assert_eq!(settings.effective_ssd_readers(true, 4, 4), 0);
        assert!(!settings.filler_enabled(0, true, true, true));
    }

    #[test]
    fn missing_source_worker_or_cache_cannot_be_enabled() {
        let mut settings = SourceSettings::from_legacy(true, true);
        settings.usb[0].reader = true;
        settings.usb[0].lanes = 4;
        assert_eq!(settings.effective_usb_readers(0, false, 4), 0);
        assert_eq!(settings.effective_usb_readers(0, true, 2), 2);
        assert_eq!(settings.effective_usb_readers(USB_SLOTS, true, 4), 0);
        assert_eq!(settings.effective_ssd_readers(false, 4, 4), 0);
        assert!(!settings.filler_enabled(0, false, true, true));
        assert!(!settings.filler_enabled(0, true, false, true));
        assert!(!settings.filler_enabled(0, true, true, false));
    }

    #[test]
    fn invalid_update_does_not_replace_last_valid_configuration() {
        let policy = SourcePolicy::new();
        let correct = SourceSettings::from_legacy(true, true);
        assert!(policy.set(correct));
        for lanes in [0, MAX_READERS + 1, 255] {
            let mut invalid = correct;
            invalid.usb[2].lanes = lanes;
            assert!(!policy.set(invalid));
            assert_eq!(policy.get(), correct);
        }
        assert!(SourceSettings::decode(SSD_BIT << 1).is_none());
    }
}

/// Runtime reader slots are assigned by policy, never by individual requests.
/// Grant one per enabled source in order, then distribute remaining slots.
/// A successful live settings command requires the complete requested plan.
pub(crate) fn reader_plan(capacity: u32, requested: [u32;3]) -> [u32;3] {
    let mut left = capacity;
    let mut out = [0;3];
    for _ in 0..4 {
        for i in 0..3 {
            if left != 0 && out[i] < requested[i] {
                out[i] += 1;
                left -= 1;
            }
        }
    }
    out
}

#[cfg(test)]
mod reader_plan_tests {
    use super::*;
    #[test]
    fn all_active_counts_and_capacity_are_bounded() {
        for capacity in 0..=10 { for lan in 1..=4 { for ssd in 0..=4 { for usb in 0..=4 {
            let want = [lan,ssd,usb];
            let plan = reader_plan(capacity,want);
            assert_eq!(plan.iter().sum::<u32>(), capacity.min(want.iter().sum()));
            for i in 0..3 { assert!(plan[i] <= want[i]); }
            if capacity > 0 { assert!(plan[0]>0); }
            if capacity >= 3 {
                for i in 0..3 { assert_eq!(plan[i]>0,want[i]>0); }
            }
        }}}}
        assert_eq!(reader_plan(10,[4,4,4]),[4,3,3]);
        assert_eq!(reader_plan(8,[1,3,4]),[1,3,4]);
    }
}
