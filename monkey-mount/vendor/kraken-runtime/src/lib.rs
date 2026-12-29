// Modified by Monkey Incorporate, 2026-12-08 — SourceGuard RC1 management and compatibility integration.
//! Kraken Mount (kraken-mount): finds FPKG .pkg files and game folders on the internal SSD and USB/extended
//! drives, keeps a per-game cache in /data/MonkeyVirtualDisc/kraken/caches/<TID>, registers each game on the
//! home screen and overlays its fakelib at launch (DESIGN.md). Web UI on port web::PORT.

// ponytail: ampr_index keeps two unused format constants (FILE_STREAMING, CHUNK_STREAMING).
#![allow(dead_code)]

#[macro_use]
mod sys;
mod i18n;
mod ampr_index;
mod archive_metadata_cache;
mod cache;
#[cfg(feature = "monkey-runtime")]
mod monkey_policy; // MONKEY_GUARDED_HOME_V1

mod config;
mod launch;
mod net;
mod network;
mod network_launch;
mod dual_free;
mod ssd_prepare;
mod ssd_control_wire;
mod ssd_control;
mod ssd_idle;
mod network_cleanup;
mod source_guard;
mod register;
mod scan;
mod storage;
mod web;

use cache::Fresh;
use config::Settings;
use scan::{Kind, Source};
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;
use web::State;

pub const DATA_DIR: &str = "/data/MonkeyVirtualDisc/kraken";

/// A system toast when `notify=1`; always logged.
fn toast(s: &Settings, msg: &str) {
    if s.notify {
        sys::notify(msg);
    } else {
        log!("{msg}");
    }
}

/// What a failed game's retry waits for: another stamp, or any build input (pkg/folder files,
/// backport, ampr dir) appearing, vanishing or changing mtime, or the game's PlayGo switch.
fn inputs_key(src: &Source, s: &Settings) -> String {
    let mut k = cache::stamp(src, s).to_string();
    k += &format!("|playgo_off={}", s.playgo_off.contains(&src.title_id));
    // A failed title must be retried after its effective AMPR choice changes.
    k += &format!("|inject_ampr={}", s.inject_ampr);
    k += &format!("|ampr_version={}", s.ampr_version);
    let p = crate::monkey_policy::read_source(src);
    k += &format!("|emus={}|playgo_off={}|emulators_only={}|force_playgo={}",
        s.add_emulators, s.playgo_off.contains(&src.title_id), p.emulators_only, p.force_playgo);
    for p in cache::inputs(src, s) {
        let mtime = std::fs::metadata(&p).and_then(|m| m.modified()).ok();
        k += &format!("|{}={mtime:?}", p.display());
    }
    k
}

/// Low /data space: the UI banner, and a toast once per run. Checked before and after builds.
fn check_space(state: &State, s: &Settings) {
    static WARNED: AtomicBool = AtomicBool::new(false);
    let free = storage::drives().into_iter().find(|d| d.mount == "/data").map_or(u64::MAX, |d| d.free);
    let low = free < s.low_space_gb << 30;
    state.low_space.store(low, Ordering::SeqCst);
    if low && !WARNED.swap(true, Ordering::SeqCst) {
        toast(s, &i18n::low_space(i18n::lang(), free >> 30));
    }
}

fn backport_of(src: &Source) -> Option<&std::path::Path> {
    match src.kind {
        Kind::Folder(_) => src.backport.as_deref(),
        Kind::Pkg => None,
    }
}

/// What build_and_register did with a title.
#[derive(PartialEq)]
enum Reg {
    /// Registered by an earlier run: only mounted.
    Kept,
    /// Registered now.
    New,
    /// Staged and mounted, registered by the pass's `install_staged` (FW 12+).
    Staged,
}

/// Builds when stale or forced, then registers.
fn build_and_register(state: &State, s: &Settings, src: &Source, fresh: &Fresh, forced: bool) -> std::io::Result<Reg> {
    let tid = &src.title_id;
    if state.mutation_hold() { return Err(std::io::Error::other("engine on hold")); }
    crate::web::physical_install_guard(src)?;
    if let (false, Fresh::Fakelib(why)) = (forced, fresh) {
        // Only fakelib/ is behind: recompose it, then go on as a fresh cache (mount or register).
        log!("{tid}: {why}; refreshing fakelib only");
        crate::web::cache_source_guard(state, src)?;
        cache::refresh_fakelib(src, s)?;
    }
    let stale = forced || !matches!(fresh, Fresh::Fresh | Fresh::Fakelib(_));
    let app0 = cache::app0(src);
    if !stale && register::is_registered(tid) {
        crate::web::physical_install_guard(src)?;
        // ponytail: registered by an earlier run; only the nullfs is redone (gone after a
        // reboot; a no-op when mounted): no sce_sys copy, no install call.
        log!("{tid}: existing Home access check started");
        let access_start = std::time::Instant::now();
        if src.kind == Kind::Pkg { cache::fix_access(src); }
        log!("{tid}: existing Home access check completed in {} ms", access_start.elapsed().as_millis());
        if state.mutation_hold() { return Err(std::io::Error::other("engine on hold")); }
        crate::web::physical_install_guard(src)?;
        register::mount(tid, &app0, backport_of(src))?;
        // Backfills titles registered before snd0info was written, and resets a rewritten path;
        // off the scan thread (and the work lock): a busy app.db waits up to 3 s.
        register::spawn_snd0info(tid, 0);
        return Ok(Reg::Kept);
    }
    if stale {
        crate::web::cache_source_guard(state, src)?;
        match fresh {
            Fresh::Stale(why) => log!("{tid}: cache stale ({why}); rebuilding"),
            Fresh::Missing => log!("{tid}: no cache; building"),
            Fresh::Fresh | Fresh::Fakelib(_) | Fresh::Moved(_) => log!("{tid}: rebuild forced"),
        }
        state.update(&src.path, |g| g.status = "building");
        check_space(state, s);
        let r = cache::build(src, s);
        check_space(state, s);
        r?;
    }
    state.update(&src.path, |g| g.status = "home_preflight");
    log!("{tid}: Home preflight started");
    crate::web::registration_source_guard(state, src)?;
    state.update(&src.path, |g| g.status = "access_check");
    log!("{tid}: Home preflight complete; access check started");
    let access_start = std::time::Instant::now();
    // Once per run per title: build_and_register runs only for titles not registered in this run.
    if src.kind == Kind::Pkg { cache::fix_access(src); }
    log!("{tid}: access check completed in {} ms; Home staging started", access_start.elapsed().as_millis());
    crate::web::registration_source_guard(state, src)?;
    state.update(&src.path, |g| g.status = "home_staging");
    let t0 = std::time::Instant::now();
    let new = register::register(tid, &app0, &cache::sce_sys(src), backport_of(src))?;
    log!("{tid}: {} in {} ms", if new { "registered" } else { "staged" }, t0.elapsed().as_millis());
    Ok(if new { Reg::New } else { Reg::Staged })
}

/// Fresh::Moved: a folder game's /system_ex/app/<TID> stack (nullfs + backport unionfs) is redone
/// on the new folder first, so a failed relink is retried next scan; then the cache is relinked
/// (a pkg's app0 is its cache dir: no remount; launch.rs mounts the pkg's folder from the stamp).
/// Only reached from the scan loop, which never runs while a game does.
fn relink_moved(state: &State, s: &Settings, src: &Source, from: &std::path::Path) -> std::io::Result<()> {
    crate::web::cache_source_guard(state, src)?;
    if src.kind != Kind::Pkg {
        crate::web::physical_install_guard(src)?;
        register::remount(&src.title_id, &cache::app0(src), backport_of(src))?;
    }
    cache::relink(src, s, from)?;
    // The moved copy may have other modes, and a registered title skips build_and_register.
    log!("{}: moved source access check started", src.title_id);
    cache::fix_access(src);
    log!("{}: moved source access check complete", src.title_id);
    toast(s, &i18n::moved(i18n::lang(), &src.title_name, &src.path.to_string_lossy()));
    Ok(())
}

/// Protect external native installs, including a partial installation observed after a scan.
fn native_protected(state: &State, src: &Source, registered: &mut HashSet<String>, failed: &mut HashMap<PathBuf, String>) -> bool {
    let Err(e) = crate::web::physical_install_guard(src) else { return false; };
    let tid = &src.title_id;
    registered.remove(tid);
    failed.remove(&src.path);
    state.titles.lock().unwrap().remove(tid);
    state.direct_folders.lock().unwrap().remove(tid);
    state.forced.lock().unwrap().remove(tid);
    state.retry_home.lock().unwrap().remove(tid);
    state.folder_install.lock().unwrap().remove(tid);
    state.folder_rebuild.lock().unwrap().remove(tid);
    state.update(&src.path, |g| { g.status = "error"; g.error = Some(format!("Native/uncertain install protected: {e}")); });
    true
}

/// One game of the scan: check, build, register, status. A failed game is retried only when
/// its inputs_key changes or a rebuild is forced.
/// `staged` collects the titles waiting for the pass's `install_staged`.
fn process(
    state: &State, s: &Settings, src: &Source, registered: &mut HashSet<String>, failed: &mut HashMap<PathBuf, String>,
    staged: &mut Vec<Source>,
) {
    let tid = &src.title_id;
    if crate::network_launch::owned(tid) { return; }
    // This automatic path is exclusively PKG/FPKG.
    debug_assert_eq!(src.kind, Kind::Pkg);
    if state.mutation_hold() || native_protected(state, src, registered, failed) { return; }
    if let Err(e)=crate::monkey_policy::validate_source_profile(src){state.update(&src.path,|g|{g.status="error";g.error=Some(e);});return;}
    let enabled = crate::monkey_policy::permitted(src);
    let effective_settings=crate::monkey_policy::effective(s,src);
    let s=&effective_settings;
    // An explicit cache request for an inactive game must not install it to Home.
    if !enabled {
        if state.forced.lock().unwrap().remove(tid) {
            state.update(&src.path, |g| g.status="building");
            let result = crate::web::cache_source_guard(state, src)
                .and_then(|()| cache::build(src,s));
            state.update(&src.path, |g| match result {
                Ok(()) => {g.status="available";g.error=None;g.cache_size=cache::size(tid);g.cache_built=cache::built_at(tid);},
                Err(e) => {g.status="error";g.error=Some(e.to_string());},
            });
        } else {state.update(&src.path, |g| {if g.status!="error" {g.status="available";g.error=None;}});}
        return;
    }
    let forced = state.forced.lock().unwrap().remove(tid);
    let retry_home = state.retry_home.lock().unwrap().remove(tid);
    // An explicit new Home request must not trust a stale in-memory registration.
    if retry_home && !register::home_db_presence(tid).is_ok_and(|(_,visible)|visible) { registered.remove(tid); }
    let mut fresh = cache::check(src, s);
    if let (false, Fresh::Moved(from)) = (forced, &fresh) {
        fresh = match relink_moved(state, s, src, from) {
            Ok(()) => cache::check(src, s),
            // The rebuild path below logs and reports what still fails.
            Err(e) => Fresh::Stale(format!("relink failed: {e}")),
        };
    }
    let r = if !forced && !retry_home && failed.get(&src.path) == Some(&inputs_key(src, s)) {
        state.update(&src.path, |g| g.status = "error");
        return;
    } else if !forced && !retry_home && matches!(fresh, Fresh::Fresh) && registered.contains(tid) {
        // Each scan: redo /system_ex/app/<TID> when it is gone or stale (USB replug, rest
        // mode); a no-op when app0 is mounted there. Status stays "ready" (no UI flicker).
        match (if state.mutation_hold() { Err(std::io::Error::other("engine on hold")) } else { crate::web::physical_install_guard(src) }).and_then(|()| register::mount(tid, &cache::app0(src), backport_of(src))) {
            Ok(()) => {
                state.direct_folders.lock().unwrap().remove(tid);
                state.update(&src.path, |g| g.status = "ready");
                return;
            }
            Err(e) => Err(e),
        }
    } else {
        state.update(&src.path, |g| g.status = "checking");
        build_and_register(state, s, src, &fresh, forced)
    };
    match r {
        Ok(Reg::Staged) => {
            state.update(&src.path, |g| g.status = "checking");
            staged.push(src.clone());
        }
        r => finish(state, s, src, registered, failed, r.map(|reg| reg == Reg::New), true),
    }
}

/// Plain folder: no cache inspection, build, chmod walk, or emulator overlay.
/// Only the existing native Home staging/mount functions are reused.
fn direct_folder_install(state: &State, src: &Source) -> std::io::Result<()> {
    let tid = &src.title_id;
    state.update(&src.path, |g| g.status = "home_preflight");
    crate::web::registration_source_guard(state, src)?;
    if state.paused() { return Err(std::io::Error::other("close the running game first")); }
    state.update(&src.path, |g| g.status = "home_staging");
    log!("{tid}: direct folder mount started (no cache, no access walk, no emulator overlay)");
    let start = std::time::Instant::now();
    let sce_sys = src.path.join("sce_sys");
    let already_direct = !state.direct_folders.lock().unwrap().insert(tid.clone());
    let result = (|| -> std::io::Result<()> {
        // Register again rather than trusting the legacy raw app.db byte search.
        if !register::register(tid, &src.path, &sce_sys, None)? {
            register::install_all(&[tid.clone()])?;
        }
        Ok(())
    })();
    if result.is_err() && !already_direct { state.direct_folders.lock().unwrap().remove(tid); }
    log!("{tid}: direct folder mount finished in {} ms (success={})", start.elapsed().as_millis(), result.is_ok());
    result
}

/// Manual folder chain. Never entered by discovery, a profile change or Rebuild All.
/// Ordinary folders take the direct path. Only explicitly enabled enhancements use cache.
fn process_folder_request(
    state: &State, base: &Settings, src: &Source, registered: &mut HashSet<String>,
    failed: &mut HashMap<PathBuf, String>,
) {
    debug_assert!(matches!(src.kind, Kind::Folder(_)));
    if crate::network_launch::owned(&src.title_id) { return; }
    if state.mutation_hold() || native_protected(state, src, registered, failed) { return; }
    if let Err(e)=crate::monkey_policy::validate_source_profile(src){state.update(&src.path,|g|{g.status="error";g.error=Some(e);});return;}
    let tid = &src.title_id;
    let install = state.folder_install.lock().unwrap().remove(tid);
    let rebuild = state.folder_rebuild.lock().unwrap().remove(tid);
    if !install && !rebuild { return; }
    let effective = crate::monkey_policy::effective(base, src);
    let s = &effective;
    log!("{tid}: manual folder request (install={install}, rebuild={rebuild})");
    let enhanced = crate::monkey_policy::folder_enhanced(src);
    if install && !enhanced && matches!(src.kind, Kind::Folder(scan::Packing::Plain)) {
        let result = direct_folder_install(state, src);
        match result {
            Ok(()) => {
                failed.remove(&src.path);
                registered.insert(tid.clone());
                state.titles.lock().unwrap().insert(tid.clone());
                state.update(&src.path, |g| { g.status = "ready"; g.error = None; g.cache_size = 0; g.cache_built = None; });
                toast(s, &i18n::registered(i18n::lang(), &src.title_name));
            }
            Err(e) => {
                log!("{tid}: direct folder install failed: {e}");
                state.update(&src.path, |g| {g.status = "error"; g.error = Some(e.to_string());});
            }
        }
        return;
    }
    if matches!(src.kind, Kind::Folder(scan::Packing::Zstd | scan::Packing::Lz4)) && !s.inject_ampr {
        state.update(&src.path, |g| {g.status = "error"; g.error = Some("Packed folder requires explicit AMPR On".into());});
        return;
    }

    if !install {
        // An explicitly requested cache rebuild is not an Install request.
        state.update(&src.path, |g| g.status = "building");
        let result = crate::web::cache_source_guard(state, src).and_then(|()| cache::build(src,s));
        let active = state.titles.lock().unwrap().contains(tid);
        state.update(&src.path, |g| match result {
            Ok(()) => {g.status=if active {"ready"} else {"available"};g.error=None;g.cache_size=cache::size(tid);g.cache_built=cache::built_at(tid);},
            Err(e) => {g.status="error";g.error=Some(e.to_string());},
        });
        return;
    }
    state.update(&src.path, |g| g.status = "checking");
    let fresh = cache::check(src, s);
    match build_and_register(state, s, src, &fresh, rebuild) {
        Ok(Reg::Staged) => {
            state.update(&src.path, |g| g.status = "checking");
            if state.mutation_hold() {
                // Retry the explicit request after the game exits, not on discovery.
                state.folder_install.lock().unwrap().insert(tid.clone());
            } else {
                let mut staged = vec![src.clone()];
                install_staged(state, base, &mut staged, registered, failed);
                if !staged.is_empty() { state.folder_install.lock().unwrap().insert(tid.clone()); }
            }
        }
        result => finish(state, s, src, registered, failed, result.map(|r| r == Reg::New), true),
    }
}

/// FW 12+: one sceAppInstUtilAppInstallAll for every title staged this pass, then each gets
/// what `process` gives a title registered on its own (status, toast, or the error).
fn install_staged(
    state: &State, s: &Settings, staged: &mut Vec<Source>, registered: &mut HashSet<String>,
    failed: &mut HashMap<PathBuf, String>,
) {
    if staged.is_empty() {
        return;
    }
    if state.mutation_hold() { return; }
    staged.retain(|src| !native_protected(state, src, registered, failed));
    if staged.is_empty() || state.mutation_hold() { return; }
    let tids: Vec<String> = staged.iter().map(|g| g.title_id.clone()).collect();
    log!("Home batch: {} title(s), install_all started", tids.len());
    let batch_start = std::time::Instant::now();
    let r = register::install_all(&tids);
    log!("Home batch: {} title(s), completed in {} ms (success={})", tids.len(), batch_start.elapsed().as_millis(), r.is_ok());
    let one = tids.len() == 1;
    for src in staged.drain(..) {
        let r = r.as_ref().map(|_| true).map_err(|e| std::io::Error::new(e.kind(), e.to_string()));
        let effective = crate::monkey_policy::effective(s, &src);
        finish(state, &effective, &src, registered, failed, r, one);
    }
    // One toast for a batch: the console shows queued toasts one by one and the PS button opens
    // the one on screen, so a toast per game (32 at once on a rebuild of all) blocked leaving a game.
    if !one {
        let l = i18n::lang();
        toast(s, &if r.is_ok() { i18n::registered_many(l, tids.len()) } else { i18n::failed_many(l, tids.len()) });
    }
}

/// Status, toast (`notify`) and failure record of a processed title. Ok(true): registered now.
fn finish(
    state: &State, s: &Settings, src: &Source, registered: &mut HashSet<String>, failed: &mut HashMap<PathBuf, String>,
    r: std::io::Result<bool>, notify: bool,
) {
    let tid = &src.title_id;
    if native_protected(state, src, registered, failed) { return; }
    let (size, built) = (cache::size(tid), cache::built_at(tid));
    match r {
        Ok(new) => {
            state.direct_folders.lock().unwrap().remove(tid);
            failed.remove(&src.path);
            registered.insert(tid.clone());
            state.titles.lock().unwrap().insert(tid.clone());
            state.update(&src.path, |g| {
                (g.status, g.error, g.cache_size, g.cache_built) = ("ready", None, size, built);
            });
            if new && notify {
                toast(s, &i18n::registered(i18n::lang(), &src.title_name));
            }
        }
        Err(e) => {
            let e = format!("{tid} ({}): {e}", src.path.display());
            log!("{e}");
            if !state.mutation_hold() && e.find("engine on hold").is_none() { failed.insert(src.path.clone(), inputs_key(src, s)); }
            state.update(&src.path, |g| {
                (g.status, g.error, g.cache_size, g.cache_built) = ("error", Some(e.clone()), size, built);
            });
            if notify {
                toast(s, &i18n::failed(i18n::lang(), &src.title_name));
            }
        }
    }
}

/// Replaces the UI's game list with the scan: an entry keeps its status while its source
/// stays listed, new ones are "pending", duplicates "duplicate". A source still being copied
/// keeps its old entry (it is not gone), a new one shows up once it is stable.
fn publish(state: &State, r: &scan::ScanResult) {
    let mut games = state.games.lock().unwrap();
    let old = std::mem::take(&mut *games);
    for src in &r.games {
        let prev = old.iter().find(|g| g.src.path == src.path && g.src.title_id == src.title_id && g.status != "duplicate");
        games.push(match prev {
            Some(g) => web::Game { src: src.clone(), ..g.clone() },
            None => web::Game { src: src.clone(), status: if src.kind == Kind::Pkg { "pending" } else { "available" }, error: None, cache_size: 0, cache_built: None },
        });
    }
    for src in &r.duplicates {
        games.push(web::Game { src: src.clone(), status: "duplicate", error: None, cache_size: 0, cache_built: None });
    }
    for (path, _) in &r.unstable {
        if let Some(g) = old.iter().find(|g| &g.src.path == path && g.status != "duplicate") {
            if !games.iter().any(|n| n.src.title_id == g.src.title_id && n.status != "duplicate") {
                games.push(g.clone());
            }
        }
    }
}
/// Debug: copies the kernel log (/dev/klog: module load failures, process crashes) to
/// /data/MonkeyVirtualDisc/kraken/klog.txt, read through the web UI's /file route.
/// ponytail: restarts the file at 4 MiB; only one reader of /dev/klog can exist.
fn klog_capture() {
    use std::io::{Read, Write};
    const OUT: &str = "/data/MonkeyVirtualDisc/kraken/klog.txt";
    let mut klog = match std::fs::File::open("/dev/klog") {
        Ok(f) => f,
        Err(e) => {
            log!("klog: cannot open /dev/klog: {e}");
            return;
        }
    };
    log!("klog: capturing to {OUT}");
    let mut buf = vec![0u8; 64 * 1024];
    let mut out = std::fs::File::create(OUT).ok();
    let mut written = 0usize;
    loop {
        let n = match klog.read(&mut buf) {
            Ok(0) => {
                std::thread::sleep(std::time::Duration::from_millis(100));
                continue;
            }
            Ok(n) => n,
            Err(e) => {
                log!("klog: read failed: {e}");
                return;
            }
        };
        if written > 4 << 20 {
            out = std::fs::File::create(OUT).ok();
            written = 0;
        }
        if let Some(f) = out.as_mut() {
            let _ = f.write_all(&buf[..n]);
        }
        written += n;
    }
}

/// The ELF the tile's page asks elfldr to start (ui.html `ELF`), as Dump Forge saves itself.
pub const SELF_COPY: &str = "/data/MonkeyVirtualDisc/kraken/kraken-mount.elf";
/// Stage 1 of ps5/build.sh, embedded only in the pushed (stage 2) ELF; the saved copy has none.
#[cfg(feature = "self-copy")]
const SELF_ELF: &[u8] = include_bytes!(env!("KRAKEN_SELF_ELF"));
#[cfg(not(feature = "self-copy"))]
const SELF_ELF: &[u8] = &[];

/// Saves SELF_ELF to SELF_COPY unless it is there already: temp file, fsync, rename.
/// ponytail: the last pushed ELF wins, no version order (Dump Forge keeps the newer one).
fn save_self_copy() {
    if SELF_ELF.is_empty() || std::fs::read(SELF_COPY).is_ok_and(|b| b == SELF_ELF) {
        return;
    }
    let tmp = format!("{SELF_COPY}.tmp");
    let r = std::fs::File::create(&tmp)
        .and_then(|mut f| std::io::Write::write_all(&mut f, SELF_ELF).and_then(|()| f.sync_all()))
        .and_then(|()| std::fs::rename(&tmp, SELF_COPY));
    match r {
        Ok(()) => log!("saved {SELF_COPY} ({} bytes): the tile starts it", SELF_ELF.len()),
        Err(e) => log!("save {SELF_COPY}: {e}"),
    }
}

/// The ampr-emu-ng release bundled in the ELF (vendor/ampr-emu-ng; ps5/build.sh checks its SHA-256).
const BUNDLED_AMPR: &[u8] = include_bytes!("../vendor/ampr-emu-ng/libSceAmpr.sprx");
const BUNDLED_AMPR_VERSION: &str = include_str!("../vendor/ampr-emu-ng/VERSION");
/// `<version> <len> <crc32>` of the copy we last wrote (bundled or downloaded); v0.4.0 wrote
/// `<len> <crc32>` (version unknown). Outside AMPR_DIR: every file there goes into fakelib/.
const BUNDLED_MARK: &str = "/data/MonkeyVirtualDisc/kraken/ampr.bundled";
const AMPR_RELEASE_URL: &str = "https://api.github.com/repos/quer3q/ampr-emu-ng/releases/latest";
const AMPR_ASSET: &str = "libSceAmpr.sprx";

fn mark_format(version: &str, len: usize, crc: u32) -> String {
    format!("{} {len} {crc:08x}", version.trim())
}

/// The mark's version when it records exactly (len, crc): Some(None) for the old format.
fn mark_version(mark: &str, len: usize, crc: u32) -> Option<Option<&str>> {
    let f: Vec<&str> = mark.split_whitespace().collect();
    let (v, l, c) = match f[..] {
        [l, c] => (None, l, c),
        [v, l, c] => (Some(v), l, c),
        _ => return None,
    };
    (l.parse::<usize>().ok()? == len && u32::from_str_radix(c, 16).ok()? == crc).then_some(v)
}

/// `vX.Y.Z` (leading v optional); None = unknown.
pub(crate) fn parse_version(v: &str) -> Option<(u32, u32, u32)> {
    let v = v.trim();
    let mut it = v.strip_prefix('v').unwrap_or(v).split('.').map(|p| p.parse::<u32>().ok());
    let r = (it.next()??, it.next()??, it.next()??);
    it.next().is_none().then_some(r)
}

/// `a` newer than `b`; an unknown version is older than any.
pub(crate) fn newer(a: Option<&str>, b: Option<&str>) -> bool {
    a.and_then(parse_version) > b.and_then(parse_version)
}

#[derive(Debug, PartialEq)]
enum Installed<'a> {
    Missing,
    /// Put there by hand: never replaced.
    Hand,
    /// A copy we wrote, with its version (None = unknown).
    Ours(Option<&'a str>),
}

/// `cur`: (len, crc32, equals the bundled copy) of AMPR_DIR/libSceAmpr.sprx, None when missing.
fn installed<'a>(cur: Option<(usize, u32, bool)>, bundled_version: &'a str, mark: Option<&'a str>) -> Installed<'a> {
    match cur {
        None => Installed::Missing,
        Some((_, _, true)) => Installed::Ours(Some(bundled_version)),
        Some((len, crc, false)) => match mark.and_then(|m| mark_version(m, len, crc)) {
            Some(v) => Installed::Ours(v),
            None => Installed::Hand,
        },
    }
}

/// The updater downloads `tag` when the file is missing or ours and older.
fn should_update(inst: &Installed, tag: &str) -> bool {
    match inst {
        Installed::Missing => true,
        Installed::Hand => false,
        Installed::Ours(v) => newer(Some(tag), *v),
    }
}

#[derive(Debug, PartialEq)]
struct Release {
    tag: String,
    url: String,
    size: usize,
}

/// tag_name and the libSceAmpr.sprx asset of a GitHub releases/latest answer.
fn parse_release(body: &[u8]) -> Result<Release, String> {
    let j: serde_json::Value = serde_json::from_slice(body).map_err(|e| format!("bad JSON: {e}"))?;
    let tag = j["tag_name"].as_str().ok_or("no tag_name")?.to_string();
    let assets = j["assets"].as_array().ok_or("no assets")?;
    let a = assets.iter().find(|a| a["name"].as_str() == Some(AMPR_ASSET)).ok_or(format!("{tag}: no {AMPR_ASSET} asset"))?;
    let url = a["browser_download_url"].as_str().ok_or("no browser_download_url")?.to_string();
    let size = a["size"].as_u64().and_then(|n| usize::try_from(n).ok()).ok_or("no asset size")?;
    Ok(Release { tag, url, size })
}

/// ELF or SELF (the signed form the PS5 loader also takes).
fn is_module(b: &[u8]) -> bool {
    b.starts_with(&[0x7f, 0x45, 0x4c, 0x46]) || b.starts_with(&[0x4f, 0x15, 0x3d, 0x1d])
}

/// Writes `b` to AMPR_DIR/libSceAmpr.sprx (0777) and records it in BUNDLED_MARK as `version`.
/// Temp file beside AMPR_DIR, not in it, so a scan never copies a half-written one.
fn write_ampr(path: &str, b: &[u8], version: &str) -> std::io::Result<()> {
    let tmp = format!("{DATA_DIR}/libSceAmpr.sprx.tmp");
    let r = std::fs::File::create(&tmp)
        .and_then(|mut f| std::io::Write::write_all(&mut f, b).and_then(|()| f.sync_all()))
        .and_then(|()| std::fs::set_permissions(&tmp, std::os::unix::fs::PermissionsExt::from_mode(0o777)))
        .and_then(|()| std::fs::rename(&tmp, path));
    if r.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    r?;
    // ponytail: no mark = the file reads as hand-placed and is never replaced again (by the bundled
    // copy or the updater) until deleted; an error here is reported, not undone.
    write_mark(version, b)
}

fn write_mark(version: &str, b: &[u8]) -> std::io::Result<()> {
    std::fs::write(BUNDLED_MARK, mark_format(version, b.len(), ampr_index::crc32(&[b])))
        .map_err(|e| std::io::Error::new(e.kind(), format!("write {BUNDLED_MARK}: {e}")))
}

/// What AMPR_DIR/libSceAmpr.sprx (`path`) is now given BUNDLED_MARK's text, and whether it equals
/// the bundled copy. Err: a read error other than NotFound.
fn read_installed<'a>(path: &str, mark: Option<&'a str>) -> std::io::Result<(Installed<'a>, bool)> {
    let cur = match std::fs::read(path) {
        Ok(cur) => Some((cur.len(), ampr_index::crc32(&[&cur]), cur == BUNDLED_AMPR)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) => return Err(e),
    };
    let bundled = cur.is_some_and(|c| c.2);
    Ok((installed(cur, BUNDLED_AMPR_VERSION.trim(), mark), bundled))
}

/// Puts the bundled libSceAmpr.sprx into AMPR_DIR when it is missing or is a copy we wrote
/// (bundled or downloaded) that is not newer. A file put there by hand (a debug build, say) is kept.
fn install_bundled_ampr() {
    let path = format!("{}/{AMPR_ASSET}", cache::AMPR_DIR);
    let bv = BUNDLED_AMPR_VERSION.trim();
    let mark = std::fs::read_to_string(BUNDLED_MARK).ok();
    match read_installed(&path, mark.as_deref()) {
        Ok((_, true)) => {
            let want = mark_format(bv, BUNDLED_AMPR.len(), ampr_index::crc32(&[BUNDLED_AMPR]));
            if mark.as_deref() != Some(want.as_str()) {
                if let Err(e) = write_mark(bv, BUNDLED_AMPR) {
                    log!("ampr: {e}");
                }
            }
            return;
        }
        Ok((Installed::Ours(v), _)) if newer(v, Some(bv)) => {
            log!("ampr: {path} is ampr-emu-ng {} (newer than the bundled {bv}): kept", v.unwrap_or("?"));
            return;
        }
        Ok((Installed::Ours(_) | Installed::Missing, _)) => {}
        Ok((Installed::Hand, _)) => {
            log!("ampr: {path} is not a bundled ampr-emu-ng: kept (delete it to get {bv})");
            return;
        }
        Err(e) => {
            log!("ampr: read {path}: {e}");
            return;
        }
    }
    match write_ampr(&path, BUNDLED_AMPR, bv) {
        Ok(()) => log!("ampr: installed bundled ampr-emu-ng {bv} ({} bytes) to {path}", BUNDLED_AMPR.len()),
        Err(e) => log!("ampr: install bundled ampr-emu-ng to {path}: {e}"),
    }
}

/// net::https_get with up to `attempts` tries 20 s apart; each failure logged.
fn get_retry(url: &str, max: usize, attempts: u32) -> Result<Vec<u8>, String> {
    let mut last = String::new();
    for n in 1..=attempts {
        match net::https_get(url, max) {
            Ok(b) => return Ok(b),
            Err(e) => {
                log!("ampr: update: GET {url} (attempt {n}/{attempts}): {e}");
                last = e.to_string();
            }
        }
        if n < attempts {
            std::thread::sleep(Duration::from_secs(20));
        }
    }
    Err(last)
}

/// A hand-placed libSceAmpr.sprx moved aside by a forced update (outside AMPR_DIR: never copied).
/// ponytail: one backup; a second forced update over another hand-placed file replaces it.
const HAND_BACKUP: &str = "/data/MonkeyVirtualDisc/kraken/libSceAmpr.sprx.hand";
const AMPR_MAX: usize = 16 << 20;
/// One update at a time: the start-up check and the web UI's "Update now" share it.
static AMPR_UPDATING: AtomicBool = AtomicBool::new(false);

fn hand_placed(path: &str) -> Result<bool, String> {
    let mark = std::fs::read_to_string(BUNDLED_MARK).ok();
    let (inst, _) = read_installed(path, mark.as_deref()).map_err(|e| format!("read {path}: {e}"))?;
    Ok(inst == Installed::Hand)
}

/// Installs the latest stable ampr-emu-ng release from GitHub. Without `force` (start-up check):
/// only when the installed file is ours (or missing) and older; a hand-placed file is kept. With
/// `force` (web UI): whatever is installed, a hand-placed file moved to HAND_BACKUP first. Returns a
/// one-line result for the UI (also logged); an install wakes the scan loop to refresh fakelibs.
fn ampr_update(state: &State, force: bool, attempts: u32) -> Result<String, String> {
    if state.mutation_hold() { return Err("engine on hold".into()); }
    if AMPR_UPDATING.swap(true, Ordering::SeqCst) {
        return Err("an update is already running".into());
    }
    let r = if state.mutation_hold() { Err("engine on hold".into()) }
        else { ampr_update_inner(state, force, attempts) };
    AMPR_UPDATING.store(false, Ordering::SeqCst);
    match &r {
        Ok(m) => log!("ampr: update: {m}"),
        Err(e) => log!("ampr: update: {e}"),
    }
    r
}

fn ampr_update_inner(state: &State, force: bool, attempts: u32) -> Result<String, String> {
    let path = format!("{}/{AMPR_ASSET}", cache::AMPR_DIR);
    let body = get_retry(AMPR_RELEASE_URL, 1 << 20, attempts).map_err(|e| format!("GET {AMPR_RELEASE_URL}: {e}"))?;
    let rel = parse_release(&body).map_err(|e| format!("{AMPR_RELEASE_URL}: {e}"))?;
    let mark = std::fs::read_to_string(BUNDLED_MARK).ok();
    let (inst, _) = read_installed(&path, mark.as_deref()).map_err(|e| format!("read {path}: {e}"))?;
    if !force && !should_update(&inst, &rel.tag) {
        let why = match inst {
            Installed::Hand => "hand-placed, kept".to_string(),
            Installed::Ours(v) => format!("installed {} is not older", v.unwrap_or("?")),
            Installed::Missing => String::new(),
        };
        return Ok(format!("latest {} skipped ({path}: {why})", rel.tag));
    }
    if rel.size > AMPR_MAX {
        return Err(format!("{} asset is {} bytes, over {AMPR_MAX}", rel.tag, rel.size));
    }
    let b = get_retry(&rel.url, AMPR_MAX, attempts).map_err(|e| format!("GET {}: {e}", rel.url))?;
    if b.len() != rel.size || !is_module(&b) {
        let magic = &b[..b.len().min(4)];
        return Err(format!(
            "{} from {}: {} bytes (asset size {}), magic {magic:02x?}: not installed",
            rel.tag, rel.url, b.len(), rel.size
        ));
    }
    if state.mutation_hold() { return Err("engine on hold; downloaded update not installed".into()); }
    // Checked again: a file put there by hand during the download is kept (forced: moved aside).
    if hand_placed(&path)? {
        if !force {
            return Ok(format!("latest {} skipped ({path}: hand-placed meanwhile, kept)", rel.tag));
        }
        std::fs::rename(&path, HAND_BACKUP).map_err(|e| format!("move {path} -> {HAND_BACKUP}: {e}"))?;
        log!("ampr: update: hand-placed {path} moved to {HAND_BACKUP}");
    }
    write_ampr(&path, &b, &rel.tag).map_err(|e| format!("install {} to {path}: {e}", rel.tag))?;
    let s = state.settings.lock().unwrap().clone();
    toast(&s, &i18n::ampr_updated(i18n::lang(), &rel.tag));
    state.wake();
    Ok(format!("installed ampr-emu-ng {} ({} bytes)", rel.tag, b.len()))
}

/// GET /api/ampr: what AMPR_DIR/libSceAmpr.sprx is now, and whether an update runs.
fn ampr_status() -> serde_json::Value {
    let path = format!("{}/{AMPR_ASSET}", cache::AMPR_DIR);
    let mark = std::fs::read_to_string(BUNDLED_MARK).ok();
    let (kind, version) = match read_installed(&path, mark.as_deref()) {
        Ok((_, true)) => ("bundled", Some(BUNDLED_AMPR_VERSION.trim())),
        Ok((Installed::Ours(Some(v)), _)) => ("downloaded", Some(v)),
        // v0.4.0 builds' mark: an older bundled copy.
        Ok((Installed::Ours(None), _)) => ("bundled", None),
        Ok((Installed::Hand, _)) => ("hand", None),
        Ok((Installed::Missing, _)) => ("missing", None),
        Err(_) => ("error", None),
    };
    serde_json::json!({"kind": kind, "version": version, "pinned_versions": ["0.5.0", "0.5.1", "0.5.2", "0.5.3", "0.5.4"], "updating": AMPR_UPDATING.load(Ordering::SeqCst)})
}

/// ampr files are loaded by every game's sandbox: 0777 like the caches. A libkernel.sprx there
/// replaces the system one for every game, which is rarely wanted.
fn prepare_ampr() {
    let Ok(rd) = std::fs::read_dir(cache::AMPR_DIR) else { return };
    for e in rd.flatten() {
        let path = e.path();
        if !path.is_file() {
            continue;
        }
        if let Err(e) = std::fs::set_permissions(&path, std::os::unix::fs::PermissionsExt::from_mode(0o777)) {
            log!("ampr: chmod 0777 {}: {e}", path.display());
        }
        if e.file_name().eq_ignore_ascii_case("libkernel.sprx") {
            log!("ampr: WARNING {} overrides the system libkernel in every game; remove it unless intended", path.display());
        }
    }
}

/// A scan pass that takes at least this long is logged with its timing.
const SLOW_PASS_MS: u128 = 1000;

/// ShadowMountPlus's process name (SMP main.c PAYLOAD_NAME): it registers and mounts the same titles.
const SMP_PROCESS: &str = "shadowmountplus.elf";

/// SMP wait_for_kstuff_ready, plus ShadowMount+ not running: polls every 2 s, one toast per
/// reason when it starts waiting for it.
fn wait_ready(state: &State) {
    let s = state.settings.lock().unwrap().clone();
    let mut waiting: Option<&str> = None;
    loop {
        let why = if !sys::kstuff_loaded() {
            Some("kstuff")
        } else if launch::find_pid(SMP_PROCESS).is_some() {
            Some("shadowmount")
        } else {
            None
        };
        *state.waiting.lock().unwrap() = why;
        match why {
            None => {
                if let Some(w) = waiting {
                    log!("{w}: ready; continuing start-up");
                }
                return;
            }
            Some(w) if waiting != Some(w) => {
                log!("waiting before start-up: {w}");
                let l = i18n::lang();
                toast(&s, if w == "kstuff" { i18n::kstuff_waiting(l) } else { i18n::smp_running(l) });
                waiting = Some(w);
            }
            Some(_) => {}
        }
        std::thread::sleep(Duration::from_secs(2));
    }
}

/// SMP auto_remove_missing_games timers (sm_game_cache.c), in memory only: a restart starts over.
#[derive(Default)]
struct MissingTimers {
    /// Title id -> second (since start) its source was first seen missing.
    since: HashMap<String, u64>,
    /// Removed from the home screen in this run while the source stays missing.
    removed: HashSet<String>,
    /// Skipped as a real install (register::is_ours), logged once per run.
    skipped: HashSet<String>,
}

impl MissingTimers {
    /// `missing`: this pass's unprotected titles with a gone source. Any other title's timer
    /// resets (source back, DLC, running). Returns the titles missing for `delay` s, not yet removed.
    fn due(&mut self, missing: &HashSet<String>, now: u64, delay: u64) -> Vec<String> {
        self.since.retain(|t, _| missing.contains(t));
        self.removed.retain(|t| missing.contains(t));
        let mut due = Vec::new();
        for t in missing {
            let since = *self.since.entry(t.clone()).or_insert(now);
            if !self.removed.contains(t) && now.saturating_sub(since) >= delay {
                due.push(t.clone());
            }
        }
        due.sort();
        due
    }
}

/// ENOENT/ENOTDIR only: any other stat error (a drive that answers badly) is not "gone".
fn gone(path: &std::path::Path) -> bool {
    matches!(std::fs::symlink_metadata(path),
        Err(e) if matches!(e.raw_os_error(), Some(libc::ENOENT | libc::ENOTDIR)))
}

/// Built caches (a `.done` stamp) whose stamp source is gone, as title id -> source. Not a title
/// this scan lists (moved, or still being copied), a running one, or one with DLC in
/// /user/addcont/<TID> (SMP keeps those; a stat error there protects too).
fn missing_sources(r: &scan::ScanResult, running: &HashSet<String>) -> HashMap<String, String> {
    let mut out = HashMap::new();
    for e in std::fs::read_dir(cache::CACHES).into_iter().flatten().flatten() {
        let tid = e.file_name().to_string_lossy().into_owned();
        let Ok(raw) = std::fs::read(e.path().join(cache::DONE)) else { continue };
        let Ok(stamp) = serde_json::from_slice::<serde_json::Value>(&raw) else { continue };
        let Some(source) = stamp["source"].as_str() else { continue };
        if running.contains(&tid)
            || r.games.iter().any(|g| g.title_id == tid)
            || r.unstable.iter().any(|(p, t)| t.as_ref() == Some(&tid) || p.as_os_str() == source)
            || !gone(source.as_ref())
            || !gone(format!("/user/addcont/{tid}").as_ref())
        {
            continue;
        }
        out.insert(tid, source.to_string());
    }
    out
}

/// One auto-remove step after a full scan pass: start/reset timers, then unregister the due
/// titles as /api/delete does (unmount without force, uninstall); the cache stays for a return.
fn auto_remove(state: &State, s: &Settings, r: &scan::ScanResult, timers: &mut MissingTimers, now: u64) {
    if !s.auto_remove_missing {
        *timers = MissingTimers { skipped: std::mem::take(&mut timers.skipped), ..Default::default() };
        return;
    }
    let running = state.running.lock().unwrap().clone();
    let missing = missing_sources(r, &running);
    let keys: HashSet<String> = missing.keys().cloned().collect();
    for tid in timers.due(&keys, now, s.auto_remove_delay_secs) {
        // A game may have started since `running` was read: stop, the next full pass retries.
        if state.paused() {
            return;
        }
        let source = &missing[&tid];
        // Never uninstall a real installed game that shares the title id; rechecked every pass.
        if let Err(p) = register::is_ours(&tid) {
            if timers.skipped.insert(tid.clone()) {
                log!("{tid}: auto-remove skipped: an installed copy exists ({})", p.display());
            }
            continue;
        }
        if let Err(e) = register::unmount_title(&tid) {
            // Retried next pass: a busy mount means the title is in use.
            log!("{tid}: auto-remove: unmount ({source}): {e}");
            continue;
        }
        // ponytail: a failed uninstall is logged once and not retried until the source returns or a restart.
        timers.removed.insert(tid.clone());
        match register::uninstall(&tid) {
            Ok(()) => {
                register::forget(&tid);
                let n = now.saturating_sub(timers.since[&tid]);
                log!("{tid}: source {source} missing for {n} s, removed from the home screen");
                state.titles.lock().unwrap().remove(&tid);
            }
            Err(e) => log!("{tid}: auto-remove: uninstall ({source}): {e}"),
        }
    }
}

fn main() {
    // ponytail: umask 0 for the whole payload, so every dir/file it creates is 0777/0666 (as SMP,
    // which mkdirs 0777) whatever elfldr passes: the game and the system services (save data,
    // trophies) read them with another uid. Code that wants a narrower mode sets it explicitly.
    unsafe { libc::umask(0) };
    // panic=abort: record the panic in kraken.log before the payload dies.
    std::panic::set_hook(Box::new(|info| sys::log_line(&format!("PANIC: {info}"))));
    for dir in [DATA_DIR, cache::CACHES, cache::AMPR_DIR] {
        if let Err(e) = std::fs::create_dir_all(dir) {
            sys::notify(&i18n::cannot_create(i18n::lang(), dir, &e.to_string()));
            return;
        }
    }
    let s = config::load();
    sys::LOG_FILE.store(s.log, Ordering::Relaxed);
    let Some(listener) = web::take_port() else {
        toast(&s, &i18n::port_busy(i18n::lang(), web::PORT));
        return;
    };
    toast(&s, i18n::started(i18n::lang()));
    log!("Monkey Mount v{} | build {} | automatic PKG/FPKG; plain folders direct mount, no cache or access walk", web::MONKEY_VERSION, web::MONKEY_BUILD_ID);
    install_bundled_ampr();
    prepare_ampr();
    std::thread::spawn(save_self_copy);
    // ponytail: debug turned on later takes effect at the next start.
    if s.debug {
        std::thread::spawn(klog_capture);
    }
    let state = Arc::new(State::new(s));
    let st = state.settings.lock().unwrap().clone();
    // Not gated on inject_ampr: pkg games get the ampr dir regardless.
    if st.ampr_auto_update {
        let state = state.clone();
        std::thread::spawn(move || {
            while state.mutation_hold() {
                if state.native_sleeping() { state.wait_native_sleep(); }
                else { std::thread::sleep(Duration::from_secs(2)); }
            }
            ampr_update(&state, false, 3)
        });
    }
    let web_state = state.clone();
    std::thread::spawn(move || web::serve(web_state, listener));
    // The web UI is up; nothing mounts until kstuff answers and ShadowMount+ is gone.
    wait_ready(&state);
    state.titles.lock().unwrap().extend(crate::network_launch::active_ids().into_iter().filter(|tid|register::is_registered(tid)&&crate::web::physical_install_guard_tid(tid).is_ok()));
    let (titles, running) = (state.titles.clone(), state.running.clone());
    let direct_folders = state.direct_folders.clone();
    let engine_stopped = state.engine_stopped.clone();
    let monitor_ready = state.activity_monitor_ready.clone();
    // MONKEY_OWNED_CACHE_V2: do not preload arbitrary caches into launch::watch.
    // The scan checks explicit activation and actual installation paths.
    let watch_state = state.clone();
    std::thread::spawn(move || launch::watch(titles, running, direct_folders, engine_stopped, monitor_ready, watch_state));
    // SSD preparation has its own lifetime, not the scan's work lock.
    // The short admission still serializes with destructive cache lifecycle.
    let ssd_state = state.clone();
    if let Err(e) = std::thread::Builder::new().name("monkey-ssd-idle".into())
        .spawn(move || crate::network_launch::run_idle_preparation(ssd_state))
    {
        log!("SSD preparation worker not started: {e}");
    }
    let (mut registered, mut failed) = (HashSet::new(), HashMap::new());
    let mut resume_folders: HashSet<String> = HashSet::new();
    // Auto-remove timers start only after the first full pass: a drive not mounted yet at start
    // looks like a missing source until then (the delay covers the rest).
    let (mut timers, mut full_pass, t0) = (MissingTimers::default(), false, std::time::Instant::now());
    loop {
        // A game runs: nothing that could touch its app0 or /system_ex mount. Rescan, rebuild
        // and purge requests stay queued (forced / purge) for after it exits.
        // ponytail: polls every 2 s instead of a wake from the watcher.
        if state.paused() || state.engine_stopped.load(Ordering::SeqCst) {
            state.busy.store(false, Ordering::SeqCst);
            if state.native_sleeping() { state.wait_native_sleep(); }
            else { std::thread::sleep(Duration::from_secs(2)); }
            continue;
        }
        // Held to the end of the pass (dropped at `continue` and before the wait): /api/delete waits on it.
        let work = state.work.lock().unwrap();
        if state.mutation_hold() { continue; }
        let pass = std::time::Instant::now();
        let s = config::load();
        sys::LOG_FILE.store(s.log, Ordering::Relaxed);
        *state.settings.lock().unwrap() = s.clone();
        state.busy.store(true, Ordering::SeqCst);
        let roots = if s.scan_paths.is_empty() { storage::default_scan_roots() } else { s.scan_paths.clone() };
        let mut r = scan::scan(&roots, s.backports, s.stability_wait_secs);
        source_guard::apply_preferences(&mut r);
        let scan_ms = pass.elapsed().as_millis();
        if state.mutation_hold() {
            state.busy.store(false, Ordering::SeqCst);
            continue;
        }
        publish(&state, &r);
        source_guard::observe_home(&state,&r.games);
        if state.engine_stopped.load(Ordering::SeqCst) {
            state.busy.store(false, Ordering::SeqCst);
            continue;
        }
        for src in &r.games { native_protected(&state, src, &mut registered, &mut failed); }
        if state.mutation_hold() { state.busy.store(false, Ordering::SeqCst); continue; }
        // Purge after the scan, so `keep` is this scan's library and every kept title rebuilds below.
        // purge() empties kept caches too, and a source still being copied is not rebuilt this pass:
        // the request waits until no source is in flight.
        static PURGE_WAIT_LOGGED: AtomicBool = AtomicBool::new(false);
        if !r.unstable.is_empty() && state.purge.load(Ordering::SeqCst) {
            if !PURGE_WAIT_LOGGED.swap(true, Ordering::SeqCst) {
                log!("purge waits: {} source(s) still being copied", r.unstable.len());
            }
        } else if state.purge.swap(false, Ordering::SeqCst) {
            PURGE_WAIT_LOGGED.store(false, Ordering::SeqCst);
            // MONKEY_OWNED_CACHE_V2: NEVER call upstream cache::purge,
            // which erases all unknown cache directories. Touch only safe generated cache directories.
            let keep: Vec<String> = r.games.iter()
                .filter(|g| g.kind == Kind::Pkg && crate::web::cache_source_guard(&state,g).is_ok())
                .map(|g| g.title_id.clone()).collect();
            if !keep.is_empty() {
                match cache::monkey_purge_generated(&keep) {
                    Ok(purged) => {
                        log!("Generated caches purged: {}", purged.len());
                        state.forced.lock().unwrap().extend(purged);
                    }
                    Err(e) => log!("Generated cache purge: {e}"),
                }
            }
        }
        // A source that left the scan (USB unplugged) goes through register::mount again when back.
        // A source still being copied stays registered (skipped this pass, not gone).
        let previously_active = state.titles.lock().unwrap().clone();
        resume_folders.retain(|tid| previously_active.contains(tid) && register::is_registered(tid));
        for g in r.games.iter().filter(|g| matches!(g.kind, Kind::Folder(_))) {
            if previously_active.contains(&g.title_id) && registered.contains(&g.title_id) && !crate::network_launch::owned(&g.title_id) {
                resume_folders.insert(g.title_id.clone());
            }
        }
        registered.retain(|t| r.games.iter().any(|g| &g.title_id == t)
            || r.unstable.iter().any(|(_, u)| u.as_ref() == Some(t)) || resume_folders.contains(t));
        // MONKEY_OWNED_CACHE_V2: only opted-in Home titles get overlays.
        // Also remove titles that are no longer enabled.
        {
            // No folder source/cache probing here. Keep only folders successfully
            // installed in THIS run, until an explicit uninstall or disappearance.
            let active = state.titles.lock().unwrap().clone();
            let permitted: HashSet<String> = r.games.iter()
                .filter(|g| if g.kind == Kind::Pkg {
                    crate::monkey_policy::permitted(g)
                        && crate::web::physical_install_guard(g).is_ok()
                        && cache::built_at(&g.title_id).is_some()
                } else { active.contains(&g.title_id) && registered.contains(&g.title_id) && crate::web::physical_install_guard(g).is_ok() })
                .map(|g| g.title_id.clone()).collect();
            let mut active_titles = state.titles.lock().unwrap();
            active_titles.retain(|tid| permitted.contains(tid) || resume_folders.contains(tid) || crate::network_launch::active_path(tid).is_some());
            active_titles.extend(permitted);
        }
        crate::network_launch::reconcile_deleted(&state);
        crate::network_launch::restore(&state);
        crate::network_launch::process_home_refresh(&state);

        check_space(&state, &s);
        let (mut full, mut staged) = (true, Vec::new());
        // V3.8: automatic runtime is PKG/FPKG only. Folder sources are published above,
        // but never enter the build, permissions or mount path without a per-title request.
        for src in r.games.iter().filter(|g| g.kind == Kind::Pkg) {
            if state.paused() || state.engine_stopped.load(Ordering::SeqCst) { full = false; break; }
            process(&state, &s, src, &mut registered, &mut failed, &mut staged);
        }
        if !state.mutation_hold() {
            // Commit the entire PKG batch BEFORE any manually requested folder work.
            install_staged(&state, &s, &mut staged, &mut registered, &mut failed);
        } else { full = false; }
        if full && !state.paused() && !state.engine_stopped.load(Ordering::SeqCst) {
            // Separate manual chain: no folder enters this function without an
            // explicit Install or per-title Rebuild request; already installed folders
            // only get a mount health check.
            for src in r.games.iter().filter(|g| matches!(g.kind, Kind::Folder(_))) {
                if state.paused() || state.engine_stopped.load(Ordering::SeqCst) { full = false; break; }
                let requested = state.folder_install.lock().unwrap().contains(&src.title_id)
                    || state.folder_rebuild.lock().unwrap().contains(&src.title_id);
                if !requested {
                    let tid=&src.title_id;
                    if !crate::network_launch::owned(tid) && registered.contains(tid) && state.titles.lock().unwrap().contains(tid) && crate::web::physical_install_guard(src).is_ok() && !state.mutation_hold() {
                        if let Err(e)=register::mount(tid,&cache::app0(src),backport_of(src)) { log!("{tid}: resume mount repair: {e}"); }
                    }
                    continue;
                }
                process_folder_request(&state, &s, src, &mut registered, &mut failed);
            }
        }
        if !cfg!(feature = "monkey-runtime") && full_pass && full && !state.paused() {
            auto_remove(&state, &s, &r, &mut timers, t0.elapsed().as_secs());
        }
        source_guard::report_queue_result(&state);
        full_pass |= full;
        if !crate::register::native_snd0_held() && !state.native_sleeping() {
            *state.cache_total.lock().unwrap() = cache::total_size();
            check_space(&state, &s);
        }
        // A quick pass every scan_interval would flood the log: only a slow one is logged.
        let pass_ms = pass.elapsed().as_millis();
        if pass_ms >= SLOW_PASS_MS {
            log!("scan pass: {} games in {pass_ms} ms (scan {scan_ms} ms)", r.games.len());
        }
        state.busy.store(false, Ordering::SeqCst);
        drop(work);
        state.wait(Duration::from_secs(s.scan_interval_secs));
    }
}


// Keep the complete upstream Kraken 0.3.1 game, cache, AppInstUtil and launch
// pipeline, including its FW12+ one-install-all Home registration flow.
#[path = "../target/ps5/.kraken-reader-src/lib.rs"]
mod monkey_pkg_reader;

#[no_mangle]
pub extern "C" fn mvd_kraken_runtime_main() -> i32 {
    let base = std::path::Path::new(DATA_DIR);
    let _ = std::fs::create_dir_all(base);
    let cfg = base.join("config.toml");
    if !cfg.exists() {
        let default = "auto_remove_missing = false\nampr_auto_update = false\nadd_emulators = true\n";
        if let Err(e) = std::fs::write(&cfg, default) {
            eprintln!("MonkeyKraken: cannot create default config: {e}");
        }
    }
    main();
    0
}
