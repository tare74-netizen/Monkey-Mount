//! SSD assist: the map and data files in /app0, and the builder that fills them
//! from USB while the FREE USB reader is parked. Blocks keep their packed form.
use super::ssd_map::{Map, Record, BLOCK, HEADER, MAX_SLOTS, RECORD};
use super::{dual_config, read_usb_locked_for_dual, sys};
use crate::rt::pack::zstd::ZstdIndex;
use ampr_format::{banana_wire, crc32_seeded, Error, Result};
use core::ffi::{c_int, CStr};
use core::sync::atomic::{AtomicI32, AtomicU32, Ordering};

const PAGE_BYTES: usize = 16 * 1024;
const CHUNK: usize = 64 * 1024;
static MAP: Map = Map::new();
/// Data file descriptor; negative until the map is loaded.
static DATA: AtomicI32 = AtomicI32::new(-1);
static META: AtomicI32 = AtomicI32::new(-1);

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
struct Buffers {
    chunk: [u8; CHUNK],
    page: [u8; PAGE_BYTES],
}
// Only the single control thread uses these.
static BUFFERS: crate::rt::sync::SyncCell<Buffers> =
    crate::rt::sync::SyncCell::new(Buffers { chunk: [0; CHUNK], page: [0; PAGE_BYTES] });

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
fn open(path: &CStr) -> c_int {
    // RDWR|CREAT. Truncation is explicitly ordered below.
    unsafe { sys::real_posix_open(path.as_ptr(), 0x202, 0o644) }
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
/// A different archive must invalidate and sync the old metadata
/// before the data file is truncated or a new header is published.
pub(crate) fn init(index: &ZstdIndex) {
    if DATA.load(Ordering::Acquire) >= 0 || !dual_config().ssd {
        return;
    }

    let meta = open(c"/app0/banana-ssd.map");

    if meta < 0 {
        return;
    }

    let data = open(c"/app0/banana-ssd.dat");

    if data < 0 {
        unsafe { sys::real_physical_close(meta); }
        return;
    }

    let prepared = (|| -> Option<()> {
        let meta_bytes = file_length(meta)?;
        let data_bytes = file_length(data)?;

        let mut header = [0u8; HEADER];
        let mut want = [0u8; HEADER];

        want[..8].copy_from_slice(b"BSSD0001");
        want[8..].copy_from_slice(index.archive_id());

        let same = if meta_bytes >= HEADER as u64 {
            // An I/O error is not evidence that the file is a new archive.
            if !read_at(meta, &mut header, 0) {
                return None;
            }

            header == want
        } else {
            false
        };

        if !same {
            // Old records must never survive under a new archive header.
            if !resize_synced(meta, 0)
                || !resize_synced(data, 0)
                || !write_at(meta, &want, 0)
                || !sync(meta)
            {
                return None;
            }

            return Some(());
        }

        let recovered = MAP.recover_prefix(
            meta_bytes,
            data_bytes,
            |at, out| read_at(meta, out, at),
            |volume| index.volume_size(u32::from(volume)).ok(),
        )?;

        // Remove only the uncommitted/invalid tail. Persist metadata
        // removal first so missing data cannot remain advertised.
        if meta_bytes != recovered.meta_bytes
            && !resize_synced(meta, recovered.meta_bytes)
        {
            return None;
        }

        if data_bytes != recovered.data_bytes
            && !resize_synced(data, recovered.data_bytes)
        {
            return None;
        }

        Some(())
    })();

    if prepared.is_none() {
        MAP.clear_unpublished();

        unsafe {
            sys::real_physical_close(meta);
            sys::real_physical_close(data);
        }

        return;
    }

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

/// Measure the actual filesystem backing an open physical file.
/// No fallback to a different drive and no estimated free-space value.
fn filesystem_available(fd: c_int, fstatfs: Fstatfs) -> Option<u64> {
    if fd < 0 {
        return None;
    }

    let mut buffer = crate::rt::ssd_space::StatfsBuffer::new();

    if unsafe { fstatfs(fd, buffer.as_mut_ptr()) } != 0 {
        return None;
    }

    buffer.available_bytes()
}

/// Both files must have known writable filesystem space.
/// Normally they share a filesystem. Taking the smaller measurement
/// also remains conservative if their backing filesystems differ.
fn control_free_bytes(data: c_int, meta: c_int) -> Option<u64> {
    let fstatfs = unsafe { sys::resolve_kernel::<Fstatfs>(c"fstatfs") }?;

    let data_free = filesystem_available(data, fstatfs)?;
    let meta_free = filesystem_available(meta, fstatfs)?;

    Some(data_free.min(meta_free))
}

/// CONTROL-only state. Never called by the DATA readers.
/// Report configured bounds and the current runtime target.
/// Physical map resizing and record eviction remain disabled.
pub(crate) fn control_status() -> (u32, u32, u32, u32, u64) {
    use ampr_format::control_wire::{UNKNOWN_U32, UNKNOWN_U64};

    if !dual_config().ssd {
        return (UNKNOWN_U32, 0, 0, 0, UNKNOWN_U64);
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
        );
    }

    let (min, _, max) = dual_config().ssd_bounds();
    let target = target_mib();
    let map_limit = MAX_SLOTS / 4;
    let free_bytes = control_free_bytes(data, meta).unwrap_or(UNKNOWN_U64);

    (
        MAP.count(),
        min.min(map_limit),
        target.min(map_limit),
        max.min(map_limit),
        free_bytes,
    )
}

/// Apply only a logical target update with a live command lease.
pub(crate) fn apply_capacity(argument: u64, deadline_ns: u64) -> bool {
    let Ok(requested) = u32::try_from(argument) else {
        return false;
    };

    if requested == 0 || !dual_config().ssd {
        return false;
    }

    let now = sys::monotonic_ns();
    if now == 0 || now >= deadline_ns {
        return false;
    }

    // Re-measure immediately rather than trusting a cached server value.
    let (used, min, current, max, free) = control_status();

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

/// Copies one block, reads it back from the SSD, then publishes it.
fn copy(index: &ZstdIndex, volume: u16, block: u32, chunk: &mut [u8; CHUNK]) -> Result<()> {
    let slot = MAP.count();
    let (data, meta) = (DATA.load(Ordering::Acquire), META.load(Ordering::Acquire));
    let start = u64::from(block) * BLOCK;
    let length = index.volume_size(u32::from(volume))?.checked_sub(start).ok_or(Error::OutOfRange)?.min(BLOCK);
    if length == 0 || data < 0 {
        return Err(Error::Invalid);
    }
    let target = u64::from(slot) * BLOCK;
    let (mut crc, mut check, mut done) = (0u32, 0u32, 0u64);
    while done < length {
        let part = &mut chunk[..(length - done).min(CHUNK as u64) as usize];
        read_usb_locked_for_dual(volume, start + done, part)?;
        crc = crc32_seeded(part, crc);
        if !write_at(data, part, target + done) {
            return Err(Error::Io);
        }
        done += part.len() as u64;
    }
    if !sync(data) {
        return Err(Error::Io);
    }
    done = 0;
    while done < length {
        let part = &mut chunk[..(length - done).min(CHUNK as u64) as usize];
        if !read_at(data, part, target + done) {
            return Err(Error::Io);
        }
        check = crc32_seeded(part, check);
        done += part.len() as u64;
    }
    let record = Record { volume, block, length: length as u32, crc };
    if check != crc
        || !write_at(meta, &record.encode(), (HEADER + slot as usize * RECORD) as u64)
        || !sync(meta)
        || !MAP.push(&record)
    {
        return Err(Error::Io);
    }
    Ok(())
}

fn volume_id(index: &ZstdIndex, name: &[u8]) -> Option<u16> {
    let mut text = [0u8; 32];
    (0..index.volume_count()).find_map(|v| {
        let n = ampr_format::zstd::volume_name(v, &mut text).ok()?;
        (n.as_bytes() == name).then(|| u16::try_from(v).ok()).flatten()
    })
}

pub(crate) const PLAN: u8 = 0;
pub(crate) const BUILDING: u8 = 1;
pub(crate) const DONE: u8 = 2;

/// Resources the builder borrows from the FREE readers.
pub(crate) struct Usb<'a> {
    /// Parks the USB reader and stops telemetry; false if it did not park.
    pub take: &'a dyn Fn() -> bool,
    pub give_back: &'a dyn Fn(),
    pub stop: &'a dyn Fn() -> bool,
}

/// One control-plane round: page through the server's plan and copy what is
/// missing. `send(state, start, out)` performs the request.
pub(crate) fn update(
    index: &ZstdIndex,
    usb: &Usb<'_>,
    send: &mut dyn FnMut(u8, u32, u32, &mut [u8]) -> Result<Option<usize>>,
) -> Result<()> {
    if DATA.load(Ordering::Acquire) < 0 {
        return Ok(());
    }
    let budget = (u64::from(target_mib()) * 4).min(u64::from(MAX_SLOTS)) as u32;
    let buffers = unsafe { &mut *BUFFERS.get() };
    let (mut start, mut taken, mut failed) = (0u32, false, false);
    while !failed && MAP.count() < budget && !(usb.stop)() {
        let state = if taken { BUILDING } else { PLAN };
        let Ok(Some(n)) = send(state, start, MAP.count(), &mut buffers.page) else { break };
        let mut rows = 0u32;
        for (name, block) in banana_wire::plan_entries(&buffers.page[..n]) {
            rows += 1;
            let Some(volume) = volume_id(index, name) else { continue };
            if MAP.get(volume, block).is_some() || MAP.count() >= budget || (usb.stop)() {
                continue;
            }
            if !taken {
                taken = true;
                if !(usb.take)() {
                    failed = true;
                    break;
                }
                let mut none = [0u8; PAGE_BYTES / 64];
                // Tell the server to stop learning before the first copy.
                let _ = send(BUILDING, u32::MAX, MAP.count(), &mut none);
            }
            if copy(index, volume, block, &mut buffers.chunk).is_err() {
                failed = true;
                break;
            }
        }
        if rows == 0 {
            break;
        }
        start = start.saturating_add(rows);
    }
    if taken {
        (usb.give_back)();
        let _ = send(DONE, u32::MAX, MAP.count(), &mut buffers.page);
    }
    Ok(())
}
