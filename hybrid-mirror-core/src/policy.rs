// SPDX-License-Identifier: GPL-3.0-or-later
//! Capacity planning for optional per-source mirrors. All sizes are bytes.
//! This is a pure policy; actual free space and filesystem overhead must be
//! checked again by the caller before writing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode { Off, Auto, Manual }
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Settings {
    pub enabled: bool,
    pub mode: Mode,
    pub max_percent: u8,
    pub manual_bytes: u64,
    pub reserve_bytes: u64,
    pub global_limit_bytes: Option<u64>,
}
impl Default for Settings {
    fn default() -> Self {
        Self {enabled:false,mode:Mode::Auto,max_percent:50,manual_bytes:32*1024*1024*1024,
              reserve_bytes:512*1024*1024,global_limit_bytes:None}
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Space {
    /// Sum of indexed packed payload lengths (not decompressed size).
    pub source_bytes:u64,
    /// Existing persisted payload bytes for this source.
    pub existing_bytes:u64,
    /// Currently available filesystem bytes.
    pub free_bytes:u64,
    /// Existing bytes charged to other sources under the global limit.
    pub other_mirror_bytes:u64,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Plan {
    pub read_enabled:bool,
    pub write_enabled:bool,
    pub cap_bytes:u64,
    pub growth_bytes:u64,
}
impl Settings {
    pub fn plan(self,s:Space)->Result<Plan,&'static str>{
        if self.max_percent>100{return Err("max_percent must be 0..=100")}
        if !self.enabled || self.mode==Mode::Off {
            return Ok(Plan{read_enabled:false,write_enabled:false,cap_bytes:0,growth_bytes:0});
        }
        let percentage=((s.source_bytes as u128 * self.max_percent as u128)/100) as u64;
        let desired=match self.mode {
            Mode::Auto=>percentage,
            Mode::Manual=>self.manual_bytes.min(percentage),
            Mode::Off=>0,
        }.min(s.source_bytes);
        let global=self.global_limit_bytes.map(|n|n.saturating_sub(s.other_mirror_bytes)).unwrap_or(u64::MAX);
        let free_cap=s.existing_bytes.saturating_add(s.free_bytes.saturating_sub(self.reserve_bytes));
        let cap=desired.min(global).min(free_cap);
        let growth=cap.saturating_sub(s.existing_bytes);
        // Never silently delete a mirror when a limit is reduced. Existing
        // verified hits remain usable, but further writes stop at the new cap.
        Ok(Plan{read_enabled:true,write_enabled:growth>0,cap_bytes:cap,growth_bytes:growth})
    }
}
#[cfg(test)]
mod tests{
    use super::*;
    fn space()->Space{Space{source_bytes:1000,existing_bytes:100,free_bytes:900,other_mirror_bytes:200}}
    #[test]fn defaults_and_limits(){
        assert_eq!(Settings::default().manual_bytes, 32 * 1024 * 1024 * 1024);
        let mut p=Settings{enabled:true,reserve_bytes:100,..Settings::default()};
        assert_eq!(p.plan(space()).unwrap().cap_bytes,500);
        p.global_limit_bytes=Some(450);
        assert_eq!(p.plan(space()).unwrap().growth_bytes,150);
        p.mode=Mode::Manual;p.manual_bytes=80;
        assert_eq!(p.plan(space()).unwrap(),Plan{read_enabled:true,write_enabled:false,cap_bytes:80,growth_bytes:0});
        p.mode=Mode::Auto;p.global_limit_bytes=None;
        let mut s=space();s.free_bytes=150;
        assert_eq!(p.plan(s).unwrap().cap_bytes,150);
        p.enabled=false;assert!(!p.plan(s).unwrap().read_enabled);
        p.max_percent=101;assert!(p.plan(s).is_err());
    }
    #[test]fn large_source_and_reduced_global_limit(){
        let p=Settings{enabled:true,max_percent:50,reserve_bytes:0,..Settings::default()};
        let s=Space{source_bytes:u64::MAX,existing_bytes:0,free_bytes:u64::MAX,other_mirror_bytes:0};
        assert_eq!(p.plan(s).unwrap().cap_bytes,u64::MAX/2);
        let p=Settings{global_limit_bytes:Some(10),..p};
        let s=Space{existing_bytes:100,other_mirror_bytes:20,..s};
        assert!(!p.plan(s).unwrap().write_enabled);
        assert!(p.plan(s).unwrap().read_enabled);
    }
}


// Multi-volume planning is independent of the file reader and operating system.
// SPDX-License-Identifier: GPL-3.0-or-later
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct VolumeSpace {
    /// Stable filesystem identity supplied by the caller, not a path alias.
    pub volume_id: u64,
    pub enabled: bool,
    /// All persisted bytes for this source on this volume, including duplicates.
    pub existing_bytes: u64,
    /// Currently available bytes on this filesystem.
    pub free_bytes: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct VolumePlan {
    pub volume_id: u64,
    pub read_enabled: bool,
    pub growth_bytes: u64,
}

/// Divide a single source-wide cache budget over selected volumes.
/// Input order is the user's write preference; earlier volumes receive space first.
/// Disabled volumes retain their data and still count toward the shared budget.
/// This is a snapshot, not a reservation. The caller must serialize admissions
/// and recheck actual filesystem space and metadata overhead before every write.
pub fn plan_volumes(
    settings: Settings,
    source_bytes: u64,
    other_mirror_bytes: u64,
    volumes: &[VolumeSpace],
) -> Result<Vec<VolumePlan>, &'static str> {
    if settings.max_percent > 100 { return Err("max_percent must be 0..=100"); }
    for (i, volume) in volumes.iter().enumerate() {
        if volumes[..i].iter().any(|v| v.volume_id == volume.volume_id) {
            return Err("duplicate filesystem identity");
        }
    }
    let existing = volumes.iter().fold(0u64, |sum, v| sum.saturating_add(v.existing_bytes));
    let active = settings.enabled && settings.mode != Mode::Off;
    let percentage = ((source_bytes as u128 * settings.max_percent as u128) / 100) as u64;
    let desired = match settings.mode {
        Mode::Off => 0,
        Mode::Auto => percentage,
        Mode::Manual => settings.manual_bytes.min(percentage),
    }.min(source_bytes);
    let global = settings.global_limit_bytes
        .map(|n| n.saturating_sub(other_mirror_bytes)).unwrap_or(u64::MAX);
    let mut remaining = if active { desired.min(global).saturating_sub(existing) } else { 0 };
    Ok(volumes.iter().map(|v| {
        let read_enabled = active && v.enabled;
        let growth_bytes = if read_enabled {
            remaining.min(v.free_bytes.saturating_sub(settings.reserve_bytes))
        } else { 0 };
        remaining -= growth_bytes;
        VolumePlan { volume_id: v.volume_id, read_enabled, growth_bytes }
    }).collect())
}

#[cfg(test)]
mod multi_volume_tests {
    use super::*;
    fn volume(id: u64, enabled: bool, existing: u64, free: u64) -> VolumeSpace {
        VolumeSpace { volume_id: id, enabled, existing_bytes: existing, free_bytes: free }
    }
    fn settings() -> Settings {
        Settings { enabled: true, reserve_bytes: 10, ..Settings::default() }
    }
    #[test]
    fn one_budget_across_three_volumes() {
        let p = plan_volumes(settings(), 1000, 0,
            &[volume(1,true,100,110), volume(2,true,100,1000), volume(3,true,0,1000)]).unwrap();
        assert_eq!(p.iter().map(|v| v.growth_bytes).collect::<Vec<_>>(), vec![100,200,0]);
        assert!(p.iter().all(|v| v.read_enabled));
    }
    #[test]
    fn disabled_volume_still_counts_and_is_never_read() {
        let p = plan_volumes(settings(), 1000, 0,
            &[volume(1,false,400,1000), volume(2,true,0,1000)]).unwrap();
        assert!(!p[0].read_enabled);
        assert_eq!(p[0].growth_bytes, 0);
        assert_eq!(p[1].growth_bytes, 100);
    }
    #[test]
    fn reduced_global_budget_preserves_reads() {
        let s = Settings { global_limit_bytes: Some(200), ..settings() };
        let p = plan_volumes(s, 1000, 100, &[volume(1,true,150,1000)]).unwrap();
        assert!(p[0].read_enabled);
        assert_eq!(p[0].growth_bytes, 0);
    }
    #[test]
    fn off_and_duplicate_filesystems() {
        let s = Settings { mode: Mode::Off, ..settings() };
        let p = plan_volumes(s, 1000, 0, &[volume(1,true,0,1000)]).unwrap();
        assert!(!p[0].read_enabled);
        assert_eq!(p[0].growth_bytes, 0);
        assert!(plan_volumes(settings(), 1000, 0,
            &[volume(1,true,0,1000), volume(1,true,0,1000)]).is_err());
    }
}
