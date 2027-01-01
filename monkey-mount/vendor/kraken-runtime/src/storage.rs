//! Drives (internal, USB, extended) and default scan roots (DESIGN.md).
use std::ffi::CString;
use std::path::Path;

pub struct Drive {
    pub mount: String,
    pub label: String,
    /// "internal" | "usb" | "ext"
    pub kind: &'static str,
    pub total: u64,
    pub free: u64,
}

const USB: usize = 8;
const EXT: usize = 2;

fn statfs(path: &str) -> Option<libc::statfs> {
    let p = CString::new(path).ok()?;
    let mut fs: libc::statfs = unsafe { std::mem::zeroed() };
    (unsafe { libc::statfs(p.as_ptr(), &mut fs) } == 0).then_some(fs)
}

fn on_name(fs: &libc::statfs) -> String {
    let b: Vec<u8> = fs.f_mntonname.iter().take_while(|&&c| c != 0).map(|&c| c as u8).collect();
    String::from_utf8_lossy(&b).into_owned()
}

/// A statfs that reports `path` itself as the mount point (an empty /mnt/usbN reports /mnt).
fn mounted(path: &str) -> Option<libc::statfs> {
    statfs(path).filter(|fs| on_name(fs) == path)
}

pub fn drives() -> Vec<Drive> {
    let mk = |mount: String, label: String, kind, fs: Option<libc::statfs>| {
        let (total, free) = fs.map_or((0, 0), |f| {
            (f.f_blocks as u64 * f.f_bsize as u64, f.f_bavail.max(0) as u64 * f.f_bsize as u64)
        });
        Drive { mount, label, kind, total, free }
    };
    let mut v = vec![mk("/data".into(), "Internal".into(), "internal", statfs("/data"))];
    for i in 0..USB {
        let m = format!("/mnt/usb{i}");
        if let Some(fs) = mounted(&m) {
            v.push(mk(m, format!("USB {}", i + 1), "usb", Some(fs)));
        }
    }
    for i in 0..EXT {
        let m = format!("/mnt/ext{i}");
        if let Some(fs) = mounted(&m) {
            v.push(mk(m, format!("Extended {}", i + 1), "ext", Some(fs)));
        }
    }
    v
}

pub fn drive_of(path: &Path) -> String {
    let p = path.to_string_lossy();
    mounted_aliases()
        .into_iter()
        .filter(|m| p == m.as_str() || p.starts_with(&format!("{m}/")))
        .max_by_key(|m| m.len())
        .unwrap_or_else(|| "/data".into())
}

/// SMP SM_DEFAULT_SCAN_PATHS_INITIALIZER (include/sm_paths.h) order, present drives only.
pub fn default_scan_roots() -> Vec<String> {
    let present = mounted_aliases();
    let ext: Vec<String> = (0..EXT).map(|i| format!("/mnt/ext{i}")).collect();
    let usb: Vec<String> = (0..USB).map(|i| format!("/mnt/usb{i}")).collect();
    let mut all = vec!["/data".to_string(), "/data/homebrew".to_string(), "/data/etaHEN/games".to_string(), "/data/PlayStation/PS5".to_string(), "/data/PS5Upload/PS5".to_string()];
    for m in &ext {
        all.push(format!("{m}/homebrew"));
        all.push(format!("{m}/etaHEN/games"));
    }
    all.extend(usb.iter().map(|m| format!("{m}/homebrew")));
    all.extend(usb.iter().map(|m| format!("{m}/etaHEN/games")));
    all.extend(usb.iter().cloned());
    all.extend(ext.iter().cloned());
    all.retain(|r| r.starts_with("/data/") || present.iter().any(|m| r == m || r.starts_with(&format!("{m}/"))));
    all
}

/// Keep explicitly configured roots and automatically discover every currently
/// mounted ordinary USB volume. Discovery does not grant delete permissions.
pub fn effective_scan_roots(configured: &[String]) -> Vec<String> {
    let defaults = default_scan_roots();
    if configured.is_empty() { return defaults; }
    append_usb_roots(configured, &defaults)
}

fn append_usb_roots(configured: &[String], defaults: &[String]) -> Vec<String> {
    let mut roots = configured.to_vec();
    for root in defaults {
        if (0..USB).any(|i| Path::new(root).starts_with(format!("/mnt/usb{i}")))
            && !roots.contains(root) {
            roots.push(root.clone());
        }
    }
    roots
}

#[cfg(test)]
mod auto_usb_tests {
    use super::*;
    #[test]
    fn old_roots_do_not_hide_second_usb() {
        let configured = vec!["/data".into(), "/mnt/usb0".into()];
        let defaults = vec!["/data/homebrew".into(), "/mnt/usb0".into(),
            "/mnt/usb1/homebrew".into(), "/mnt/usb1".into(), "/mnt/ext0".into()];
        assert_eq!(append_usb_roots(&configured, &defaults), vec![
            "/data", "/mnt/usb0", "/mnt/usb1/homebrew", "/mnt/usb1"]);
    }
    #[test]
    fn automatic_paths_are_not_duplicated_or_expanded_to_other_mounts() {
        let configured = vec!["/custom".into(), "/mnt/usb1".into()];
        let defaults = vec!["/mnt/usb1".into(), "/mnt/usb10".into(), "/mnt/ext1".into()];
        assert_eq!(append_usb_roots(&configured, &defaults), configured);
    }
}

/// USB drives and the USB extended storage (/mnt/ext0) can be ejected; /mnt/ext1 is the M.2 slot
/// (SMP sm_usb_mount_path).
pub fn ejectable(mount: &str) -> bool {
    mount == "/mnt/ext0" || (0..USB).any(|i| mount == format!("/mnt/usb{i}"))
}

pub fn mounted_aliases() -> Vec<String> {
    (0..USB)
        .map(|i| format!("/mnt/usb{i}"))
        .chain((0..EXT).map(|i| format!("/mnt/ext{i}")))
        .filter(|m| mounted(m).is_some())
        .collect()
}
