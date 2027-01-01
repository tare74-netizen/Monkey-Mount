//! SSD assist: the map and data files in /app0, and the builder that fills them
//! from the verified USB source, reserved exclusively for filling the cache.
use super::ssd_map::{
    Map, Record, StartupAccess, BLOCK, HEADER, MAX_SLOTS, RECORD,
};
use super::{dual_config, read_usb_for_filler, ssd_assist_requested, usb_filler_requested, sys};
use crate::rt::pack::zstd::ZstdIndex;
use ampr_format::{Error, Result};
use crate::rt::ssd_copy::{CopyIo, CopyJob, CopyMailbox, copy_verified};
use core::ffi::{c_int, CStr};
use core::sync::atomic::{AtomicBool, AtomicI32, AtomicU32, Ordering};

const CHUNK: usize = 64 * 1024;
static MAP: Map = Map::new();
/// Data file descriptor; negative until the map is loaded.
static DATA: AtomicI32 = AtomicI32::new(-1);
static META: AtomicI32 = AtomicI32::new(-1);

/// Stable local cache ownership, held for the runtime lifetime.
/// Never unlink or replace banana-ssd.lock while this cache exists.
static OWNER: AtomicI32 = AtomicI32::new(-1);

/// Zero means the configured initial target. Updated by CONTROL only.
static RUN_TARGET_MIB: AtomicU32 = AtomicU32::new(0);

fn target_mib() -> u32 {
    let current = RUN_TARGET_MIB.load(Ordering::Acquire);

    if current == 0 {
        dual_config().ssd_mib
    } else {
        current
    }
}
// Only the physical SSD copy worker accesses COPY_CHUNK.
static COPY_CHUNK: crate::rt::sync::SyncCell<[u8; CHUNK]> =
    crate::rt::sync::SyncCell::new([0; CHUNK]);

static COPY: CopyMailbox = CopyMailbox::new();

/// A failed metadata publication disables new writes until the next load.
/// Already published reader mappings remain available.
static WRITES_DISABLED: AtomicBool = AtomicBool::new(false);

// The initial mount can overlap cancellation of an offline preparation.
// Only a real lock-contention failure is retried by background workers.
static INIT_BUSY: AtomicBool = AtomicBool::new(false);
static INIT_RETRY: AtomicBool = AtomicBool::new(false);

struct InitAttempt;
impl Drop for InitAttempt {
    fn drop(&mut self) {
        INIT_BUSY.store(false, Ordering::Release);
    }
}

pub(crate) fn init_pending() -> bool {
    INIT_RETRY.load(Ordering::Acquire) || INIT_BUSY.load(Ordering::Acquire)
}

type Pwrite = unsafe extern "C" fn(c_int, *const u8, usize, i64) -> isize;
type Fsync = unsafe extern "C" fn(c_int) -> c_int;

fn read_at(fd: c_int, mut out: &mut [u8], mut at: u64) -> bool {
    while !out.is_empty() {
        let n = unsafe { sys::real_physical_pread(fd, out.as_mut_ptr().cast(), out.len(), at as i64) };
        if n > 0 && n as usize <= out.len() {
            at += n as u64;
            out = &mut out[n as usize..];
        } else if !(n < 0 && sys::errno() == 4) {
            return false;
        }
    }
    true
}
fn write_at(fd: c_int, mut data: &[u8], mut at: u64) -> bool {
    let Some(pwrite) = (unsafe { sys::resolve_kernel::<Pwrite>(c"pwrite") }) else { return false };
    while !data.is_empty() {
        let n = unsafe { pwrite(fd, data.as_ptr(), data.len(), at as i64) };
        if n > 0 && n as usize <= data.len() {
            at += n as u64;
            data = &data[n as usize..];
        } else if !(n < 0 && sys::errno() == 4) {
            return false;
        }
    }
    true
}
fn sync(fd: c_int) -> bool {
    unsafe { sys::resolve_kernel::<Fsync>(c"fsync") }.is_some_and(|f| unsafe { f(fd) } == 0)
}
fn open_lock() -> c_int {
    // The existing coordination file needs no write access for flock.
    // RDONLY | NOFOLLOW | NONBLOCK.
    let path = c"/app0/banana-ssd.lock";
    let fd = unsafe { sys::real_posix_open(path.as_ptr(), 0x104, 0) };
    if fd >= 0 || sys::errno() != 2 {
        return fd;
    }

    // Only genuine ENOENT permits creation, with the original owner/mode.
    // RDWR | CREAT | NOFOLLOW | NONBLOCK.
    unsafe { sys::real_posix_open(path.as_ptr(), 0x306, 0o644) }
}

fn open_existing(path: &CStr) -> (c_int, bool) {
    // RDWR | NOFOLLOW. Never create or truncate cache files.
    let fd = unsafe {
        sys::real_posix_open(path.as_ptr(), 0x102, 0)
    };

    if fd >= 0 {
        return (fd, true);
    }

    // Existing verified cache may still be useful read-only.
    let fd = unsafe {
        sys::real_posix_open(path.as_ptr(), 0x100, 0)
    };

    (fd, false)
}

/// The Manager uses this same physical lock file before preparing
/// the cache outside gameplay. Unsupported locking disables SSD
/// assist, not the normal LAN/USB read chain.
fn lock_cache() -> (c_int, bool) {
    type Flock = unsafe extern "C" fn(c_int, c_int) -> c_int;

    let Some(flock) =
        (unsafe { sys::resolve_kernel::<Flock>(c"flock") })
    else {
        return (-1, false);
    };

    let fd = open_lock();

    if fd < 0 {
        return (-1, false);
    }

    // FreeBSD LOCK_EX | LOCK_NB. Capture errno before close.
    if unsafe { flock(fd, 2 | 4) } != 0 {
        let errno = sys::errno();
        unsafe { sys::real_physical_close(fd); }
        return (-1, matches!(errno, 4 | 35));
    }

    (fd, false)
}

type Lseek = unsafe extern "C" fn(c_int, i64, c_int) -> i64;
type Ftruncate = unsafe extern "C" fn(c_int, i64) -> c_int;

fn file_length(fd: c_int) -> Option<u64> {
    let seek = unsafe { sys::resolve_kernel::<Lseek>(c"lseek") }?;

    let length = unsafe { seek(fd, 0, 2) }; // SEEK_END

    u64::try_from(length).ok()
}

fn resize_synced(fd: c_int, length: u64) -> bool {
    let Ok(length) = i64::try_from(length) else {
        return false;
    };

    let Some(truncate) =
        (unsafe { sys::resolve_kernel::<Ftruncate>(c"ftruncate") })
    else {
        return false;
    };

    (unsafe { truncate(fd, length) == 0 }) && sync(fd)
}

/// Once per mount, before publishing DATA to any reader.
///
/// Startup only inspects an existing cache. A missing, foreign or
/// incomplete cache remains untouched. Authorized preparation belongs
/// to the Manager, not to an offline game mount.
pub(crate) fn init(index: &ZstdIndex) {
    if DATA.load(Ordering::Acquire) >= 0 || !dual_config().ssd {
        return;
    }

    if INIT_BUSY.swap(true, Ordering::AcqRel) {
        return;
    }
    let _attempt = InitAttempt;
    // Another background attempt may have completed before this one.
    if DATA.load(Ordering::Acquire) >= 0 {
        return;
    }
    INIT_RETRY.store(false, Ordering::Release);
    let (owner, retry) = lock_cache();

    if owner < 0 {
        INIT_RETRY.store(retry, Ordering::Release);
        return;
    }

    // A durable offline relocation may have been interrupted.
    // Do not recover/truncate or expose either cache file until the
    // Manager completes its transaction under this same lock.
    // RDONLY | NOFOLLOW | NONBLOCK; never create the journal here.
    let journal = unsafe {
        sys::real_posix_open(
            c"/app0/banana-ssd.shrink".as_ptr(), 0x104, 0,
        )
    };

    if journal >= 0 {
        unsafe {
            sys::real_physical_close(journal);
            sys::real_physical_close(owner);
        }
        return;
    }

    // Only a genuine ENOENT proves that no transaction is pending.
    if sys::errno() != 2 {
        unsafe { sys::real_physical_close(owner); }
        return;
    }

    let (meta, meta_writable) =
        open_existing(c"/app0/banana-ssd.map");

    if meta < 0 {
        unsafe { sys::real_physical_close(owner); }
        return;
    }

    let (data, data_writable) =
        open_existing(c"/app0/banana-ssd.dat");

    if data < 0 {
        unsafe {
            sys::real_physical_close(meta);
            sys::real_physical_close(owner);
        }
        return;
    }

    let prepared = (|| -> Option<StartupAccess> {
        let meta_bytes = file_length(meta)?;
        let data_bytes = file_length(data)?;

        MAP.recover_existing(
            index.archive_id(),
            meta_bytes,
            data_bytes,
            |at, out| read_at(meta, out, at),
            |volume| index.volume_size(u32::from(volume)).ok(),
        )
    })();

    let Some(access) = prepared else {
        MAP.clear_unpublished();

        unsafe {
            sys::real_physical_close(meta);
            sys::real_physical_close(data);
            sys::real_physical_close(owner);
        }

        return;
    };

    // Preserve the recovered prefix, but never append over an
    // uncommitted tail or use read-only descriptors for new writes.
    // A clean writable pair still requires an authorized build lease.
    WRITES_DISABLED.store(
        !meta_writable
            || !data_writable
            || access != StartupAccess::AppendReady,
        Ordering::Release,
    );

    OWNER.store(owner, Ordering::Release);
    META.store(meta, Ordering::Release);
    DATA.store(data, Ordering::Release);
}

/// CONTROL-only inventory of already published map records.
///
/// The caller captures total once and pages that append-only prefix.
/// Returned bytes are BSSD0001 metadata records, not packed game data.
/// Older records have been structurally recovered but their payload CRC
/// is not re-read solely for an inventory request.
pub(crate) fn control_inventory_page(
    start: u32,
    total: u32,
    out: &mut [u8],
) -> Option<usize> {
    if DATA.load(Ordering::Acquire) < 0 {
        return None;
    }

    let meta = META.load(Ordering::Acquire);

    if meta < 0 {
        return None;
    }

    MAP.export_page(
        start,
        total,
        out,
        |at, dst| read_at(meta, dst, at),
    )
}

/// No payload access or filesystem call.
pub(crate) fn has_blocks() -> bool {
    DATA.load(Ordering::Acquire) >= 0 && MAP.count() != 0
}

pub(crate) fn control_used_blocks() -> Option<u32> {
    (DATA.load(Ordering::Acquire) >= 0).then(|| MAP.count())
}

// The dedicated SSD reader never claims a partially cached window.
// After a physical failure it yields future work to the existing LAN readers.
static SSD_READER_FAILED: AtomicBool = AtomicBool::new(false);

pub(crate) fn reader_can_read(volume: u16, offset: u64, length: usize) -> bool {
    !SSD_READER_FAILED.load(Ordering::Acquire)
        && DATA.load(Ordering::Acquire) >= 0
        && MAP.pieces(volume, offset, length, &mut |_, _| true)
}

pub(crate) fn disable_dedicated_reader() {
    SSD_READER_FAILED.store(true, Ordering::Release);
}

/// LAN lanes. One load when SSD assist is off; false means "read it from LAN".
pub(crate) fn read(volume: u16, offset: u64, out: &mut [u8]) -> bool {
    let fd = DATA.load(Ordering::Acquire);
    if fd < 0 {
        return false;
    }
    let mut done = 0usize;
    let length = out.len();
    MAP.pieces(volume, offset, length, &mut |at, n| {
        let ok = read_at(fd, &mut out[done..done + n], at);
        done += n;
        ok
    })
}

type Fstatfs =
    unsafe extern "C" fn(c_int, *mut core::ffi::c_void) -> c_int;

// The PS5 SDK's libkernel stubs export _fstatfs, not the SDK libc
// wrapper fstatfs. Try the native export first; keep the older aliases
// as optional fallbacks. NIDs computed with generate_payload_exports.py.
static FSTATFS_SDK_NAME: sys::LazySym = sys::LazySym::new(c"_fstatfs");
static FSTATFS_SDK_NID: sys::LazySym = sys::LazySym::new(c"17Mfe1B3X6U");
static FSTATFS_NAME: sys::LazySym = sys::LazySym::new(c"fstatfs");
static FSTATFS_NID: sys::LazySym = sys::LazySym::new(c"+rWFNYiNaEM");

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SpaceSymbol {
    SdkName,
    SdkNid,
    Name,
    Nid,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SpaceFile {
    Data,
    Meta,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SpaceFailure {
    Call(i32),
    InvalidOutput,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SpaceDiagnostic {
    Disabled,
    CacheNotOpen,
    SymbolUnavailable,
    Failed(SpaceSymbol, SpaceFile, SpaceFailure),
    Ready(SpaceSymbol),
}

/// Measure the filesystem backing the actual open physical file.
/// No fallback to a different drive and no estimated free-space value.
fn filesystem_available(
    fd: c_int,
    fstatfs: Fstatfs,
) -> core::result::Result<u64, SpaceFailure> {
    let mut buffer = crate::rt::ssd_space::StatfsBuffer::new();

    if unsafe { fstatfs(fd, buffer.as_mut_ptr()) } != 0 {
        return Err(SpaceFailure::Call(sys::errno()));
    }

    buffer.available_bytes().ok_or(SpaceFailure::InvalidOutput)
}

/// Both physical files must have a valid measurement. Retain the lower
/// available-space value even when their backing filesystems differ.
fn measure_space(
    data: c_int,
    meta: c_int,
    fstatfs: Fstatfs,
    symbol: SpaceSymbol,
) -> core::result::Result<u64, SpaceDiagnostic> {
    let data_free = filesystem_available(data, fstatfs)
        .map_err(|error| SpaceDiagnostic::Failed(symbol, SpaceFile::Data, error))?;
    let meta_free = filesystem_available(meta, fstatfs)
        .map_err(|error| SpaceDiagnostic::Failed(symbol, SpaceFile::Meta, error))?;
    Ok(data_free.min(meta_free))
}

fn control_free_bytes(data: c_int, meta: c_int) -> (Option<u64>, SpaceDiagnostic) {
    let mut diagnostic = SpaceDiagnostic::SymbolUnavailable;
    let mut seen = [0usize; 4];
    let mut count = 0usize;

    for (entry, symbol) in [
        (&FSTATFS_SDK_NAME, SpaceSymbol::SdkName),
        (&FSTATFS_SDK_NID, SpaceSymbol::SdkNid),
        (&FSTATFS_NAME, SpaceSymbol::Name),
        (&FSTATFS_NID, SpaceSymbol::Nid),
    ] {
        let Some(f) = (unsafe { entry.get::<Fstatfs>() }) else { continue };
        let address = f as usize;
        if seen[..count].contains(&address) {
            continue;
        }
        seen[count] = address;
        count += 1;

        match measure_space(data, meta, f, symbol) {
            Ok(bytes) => return (Some(bytes), SpaceDiagnostic::Ready(symbol)),
            Err(error) => diagnostic = error,
        }
    }

    (None, diagnostic)
}

/// CONTROL-only state. Never called by the DATA readers.
/// Report configured bounds and the current runtime target.
/// Physical map resizing and record eviction remain disabled.
pub(crate) fn control_status() -> (u32, u32, u32, u32, u64, SpaceDiagnostic) {
    use ampr_format::control_wire::{UNKNOWN_U32, UNKNOWN_U64};

    if !ssd_assist_requested() {
        return (UNKNOWN_U32, 0, 0, 0, UNKNOWN_U64, SpaceDiagnostic::Disabled);
    }

    let data = DATA.load(Ordering::Acquire);
    let meta = META.load(Ordering::Acquire);

    if data < 0 || meta < 0 {
        return (
            UNKNOWN_U32,
            UNKNOWN_U32,
            UNKNOWN_U32,
            UNKNOWN_U32,
            UNKNOWN_U64,
            SpaceDiagnostic::CacheNotOpen,
        );
    }

    let (min, _, max) = dual_config().ssd_bounds();
    let target = target_mib();
    let map_limit = MAX_SLOTS / 4;
    let (free_bytes, diagnostic) = control_free_bytes(data, meta);

    (
        MAP.count(),
        min.min(map_limit),
        target.min(map_limit),
        max.min(map_limit),
        free_bytes.unwrap_or(UNKNOWN_U64),
        diagnostic,
    )
}

/// Apply only a logical target update with a live command lease.
pub(crate) fn apply_capacity(argument: u64, deadline_ns: u64) -> bool {
    let Ok(requested) = u32::try_from(argument) else {
        return false;
    };

    if requested == 0 || !ssd_assist_requested() {
        return false;
    }

    let now = sys::monotonic_ns();
    if now == 0 || now >= deadline_ns {
        return false;
    }

    // Re-measure immediately rather than trusting a cached server value.
    let (used, min, current, max, free, _) = control_status();

    if !ampr_format::control_wire::capacity_target_allowed(
        used, min, current, max, free, requested,
    ) {
        return false;
    }

    let now = sys::monotonic_ns();
    if now == 0 || now >= deadline_ns {
        return false;
    }

    RUN_TARGET_MIB.store(requested, Ordering::Release);
    true
}

/// CONTROL owns reservation state; the worker owns physical disk writes.
pub(crate) fn control_worker_ready() -> bool {
    usb_filler_requested()
        && super::usb_source_present()
        && COPY.ready()
        && DATA.load(Ordering::Acquire) >= 0
        && META.load(Ordering::Acquire) >= 0
        && !WRITES_DISABLED.load(Ordering::Acquire)
}

pub(crate) fn control_worker_idle() -> bool {
    COPY.idle()
}

pub(crate) fn control_worker_active() -> bool {
    COPY.active()
}

pub(crate) fn control_submit(job: CopyJob, deadline: u64) -> bool {
    usb_filler_requested()
        && control_worker_ready()
        && COPY.submit(job, deadline)
}

pub(crate) fn control_renew_copy(deadline: u64) -> bool {
    usb_filler_requested() && COPY.renew(deadline)
}

pub(crate) fn control_cancel_copy() {
    COPY.cancel();
}

pub(crate) fn control_take_copy_result() -> Option<bool> {
    COPY.take_result()
}

struct PhysicalCopy<'a> {
    allowed: &'a dyn Fn() -> bool,
    data: c_int,
    meta: c_int,
    job: CopyJob,
    length: u32,
}

impl CopyIo for PhysicalCopy<'_> {
    fn read_source(
        &mut self,
        offset: u64,
        out: &mut [u8],
    ) -> Result<()> {
        // Builder reads are deliberately excluded from telemetry learning.
        read_usb_for_filler(
            self.job.volume,
            u64::from(self.job.block) * BLOCK + offset,
            out, self.allowed,
        )
    }

    fn write_data(&mut self, offset: u64, data: &[u8]) -> Result<()> {
        if write_at(
            self.data,
            data,
            u64::from(self.job.slot) * BLOCK + offset,
        ) {
            Ok(())
        } else {
            Err(Error::Io)
        }
    }

    fn sync_data(&mut self) -> Result<()> {
        if sync(self.data) {
            Ok(())
        } else {
            Err(Error::Io)
        }
    }

    fn read_data(
        &mut self,
        offset: u64,
        out: &mut [u8],
    ) -> Result<()> {
        if read_at(
            self.data,
            out,
            u64::from(self.job.slot) * BLOCK + offset,
        ) {
            Ok(())
        } else {
            Err(Error::Io)
        }
    }

    fn commit(&mut self, length: u32, crc: u32) -> Result<()> {
        if length != self.length
            || MAP.count() != self.job.slot
            || MAP.get(self.job.volume, self.job.block).is_some()
        {
            return Err(Error::Invalid);
        }

        let record = Record {
            volume: self.job.volume,
            block: self.job.block,
            length,
            crc,
        };

        let at = HEADER as u64
            + u64::from(self.job.slot) * RECORD as u64;

        if !write_at(self.meta, &record.encode(), at)
            || !sync(self.meta)
            || !MAP.push(&record)
        {
            // Do not continue writing after uncertain metadata publication.
            // Remove the uncommitted record tail if the device permits it.
            WRITES_DISABLED.store(true, Ordering::Release);

            let _ = resize_synced(self.meta, at);

            return Err(Error::Io);
        }

        Ok(())
    }
}

fn copy_job(
    index: &ZstdIndex,
    job: CopyJob,
    allowed: &dyn Fn() -> bool,
) -> Result<()> {
    const RESERVE: u64 = 256 * 1024 * 1024;

    if !allowed() || WRITES_DISABLED.load(Ordering::Acquire) {
        return Err(Error::Io);
    }

    let (used, _, target, max, free, _) = control_status();

    if used != job.slot
        || target != job.target_mib
        || target > max
        || target == 0
        || used >= target.saturating_mul(4).min(MAX_SLOTS)
        || free == ampr_format::control_wire::UNKNOWN_U64
        || free < RESERVE + BLOCK + RECORD as u64
        || MAP.get(job.volume, job.block).is_some()
    {
        return Err(Error::Invalid);
    }

    let data = DATA.load(Ordering::Acquire);
    let meta = META.load(Ordering::Acquire);

    if data < 0 || meta < 0 {
        return Err(Error::Invalid);
    }

    let start = u64::from(job.block) * BLOCK;

    let length = index.volume_size(u32::from(job.volume))?
        .checked_sub(start)
        .ok_or(Error::OutOfRange)?
        .min(BLOCK);

    if length == 0 {
        return Err(Error::Invalid);
    }

    let mut io = PhysicalCopy {
        allowed,
        data,
        meta,
        job,
        length: length as u32,
    };

    let chunk = unsafe { &mut *COPY_CHUNK.get() };

    copy_verified(
        &mut io,
        length as u32,
        chunk,
        allowed,
    )
}

/// Independent physical copy worker. It shares the verified USB device
/// with an optional direct reader; each bounded copy chunk yields to foreground I/O.
/// Publication precedes a best-effort scheduler wake, not vice versa.
pub(crate) fn run_copy_worker(
    index: &ZstdIndex,
    stop: &dyn Fn() -> bool,
    pause_ms: &dyn Fn(u32),
    published: &dyn Fn(),
) {
    COPY.set_ready(true);

    while !stop() {
        if init_pending() {
            init(index);
            if init_pending() {
                pause_ms(250);
                continue;
            }
        }
        let Some(job) = COPY.take() else {
            pause_ms(10);
            continue;
        };

        let allowed = || {
            !stop()
                && usb_filler_requested()
                && COPY.allowed(sys::monotonic_ns())
                && !WRITES_DISABLED.load(Ordering::Acquire)
        };

        let success = allowed() && copy_job(index, job, &allowed).is_ok();
        if success {
            published();
        }
        let _ = COPY.finish(success);
    }

    COPY.set_ready(false);
    COPY.cancel();

    // A queued job at shutdown must not start a new physical copy.
    if COPY.take().is_some() {
        let _ = COPY.finish(false);
    }
}
