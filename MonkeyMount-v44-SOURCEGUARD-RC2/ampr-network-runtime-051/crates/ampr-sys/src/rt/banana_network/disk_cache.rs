//! Persistent PS5 SSD block cache for Banana Network Zstd volumes.
//! Stores 64 KiB immutable volume blocks under `/app0/.bnet-cache/` in a
//! 4-way set-associative layout bound to the mounted Zstd `archive_id`,
//! drained asynchronously by a dedicated background writer thread without
//! holding set locks across disk I/O.

use super::{
    super::{
        pack::zstd::ZstdIndex,
        sync::{Mutex, Once, SyncCell},
        sys,
    },
    log, logf, Config,
};
use ampr_format::{Error, Result};
use core::{
    ffi::{c_int, c_void},
    ptr,
    sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering},
};

pub(super) const BLOCK_SHIFT: u32 = 16;
pub(super) const BLOCK_SIZE: usize = 1 << BLOCK_SHIFT;
pub(super) const DEFAULT_MAX_BYTES: u64 = 2048 * 1024 * 1024;
pub(super) const MIN_MAX_BYTES: u64 = 64 * 1024 * 1024;
pub(super) const MAX_MAX_BYTES: u64 = 32768 * 1024 * 1024;

const WAYS: usize = 4;
const MAX_SETS: usize = 131072;
const MAX_SLOTS: usize = MAX_SETS * WAYS;
const SET_LOCK_STRIPES: usize = 128;
const WRITE_QUEUE_LEN: usize = 32;

const HEADER_MAGIC: &[u8; 8] = b"BNCACHE2";
const HEADER_VERSION: u32 = 2;
const HEADER_SIZE: usize = 64;
const ENTRY_SIZE: usize = 16;

const TAG_VALID: u64 = 1u64 << 63;
const TAG_WRITING: u64 = 1u64 << 62;
const TAG_REF: u64 = 1u64 << 61;
const TAG_FLAGS_MASK: u64 = TAG_VALID | TAG_WRITING | TAG_REF;
const TAG_KEY_MASK: u64 = !TAG_FLAGS_MASK;
const MAX_TRACKED_BLOCK_IDX: u64 = (1u64 << 45) - 1;

const O_RDWR_CREAT: c_int = 0x0202;
const O_RDWR_CREAT_TRUNC: c_int = 0x0602;
const EINTR: c_int = 4;
const EEXIST: c_int = 17;

#[derive(Clone, Copy)]
pub(super) struct CachePolicy {
    pub(super) enabled: bool,
    pub(super) verify_crc: bool,
    pub(super) max_bytes: u64,
}

impl CachePolicy {
    pub(super) const fn disabled() -> Self {
        Self {
            enabled: false,
            verify_crc: true,
            max_bytes: 0,
        }
    }

    pub(super) const fn default_enabled() -> Self {
        Self {
            enabled: true,
            verify_crc: true,
            max_bytes: DEFAULT_MAX_BYTES,
        }
    }
}

#[repr(C)]
#[derive(Clone, Copy)]
struct DiskEntry {
    tag: u64,
    last_use: u32,
    crc32: u32,
}

impl DiskEntry {
    const EMPTY: Self = Self {
        tag: 0,
        last_use: 0,
        crc32: 0,
    };

    #[inline]
    fn is_valid(self) -> bool {
        (self.tag & TAG_VALID) != 0 && (self.tag & TAG_WRITING) == 0
    }

    #[inline]
    fn is_busy(self) -> bool {
        (self.tag & (TAG_VALID | TAG_WRITING)) != 0
    }

    #[inline]
    fn key(self) -> u64 {
        self.tag & TAG_KEY_MASK
    }

    #[inline]
    fn to_bytes(self) -> [u8; ENTRY_SIZE] {
        let mut out = [0u8; ENTRY_SIZE];
        let clean = if self.is_valid() {
            Self {
                tag: self.tag & !TAG_REF,
                last_use: self.last_use,
                crc32: self.crc32,
            }
        } else {
            Self::EMPTY
        };
        out[0..8].copy_from_slice(&clean.tag.to_le_bytes());
        out[8..12].copy_from_slice(&clean.last_use.to_le_bytes());
        out[12..16].copy_from_slice(&clean.crc32.to_le_bytes());
        out
    }

    #[inline]
    fn from_bytes(raw: &[u8; ENTRY_SIZE]) -> Self {
        let mut b8 = [0u8; 8];
        let mut b4 = [0u8; 4];
        b8.copy_from_slice(&raw[0..8]);
        let tag = u64::from_le_bytes(b8) & !TAG_REF;
        b4.copy_from_slice(&raw[8..12]);
        let last_use = u32::from_le_bytes(b4);
        b4.copy_from_slice(&raw[12..16]);
        let crc32 = u32::from_le_bytes(b4);
        Self {
            tag,
            last_use,
            crc32,
        }
    }
}

#[repr(C)]
struct WriteJob {
    key: u64,
    set: usize,
    data: [u8; BLOCK_SIZE],
}

impl WriteJob {
    const fn empty() -> Self {
        Self {
            key: 0,
            set: 0,
            data: [0u8; BLOCK_SIZE],
        }
    }
}

struct WriteQueue {
    jobs: [WriteJob; WRITE_QUEUE_LEN],
    head: usize,
    tail: usize,
    count: usize,
}

impl WriteQueue {
    const fn new() -> Self {
        Self {
            jobs: [const { WriteJob::empty() }; WRITE_QUEUE_LEN],
            head: 0,
            tail: 0,
            count: 0,
        }
    }
}

struct CacheRuntime {
    index_fd: c_int,
    data_fd: c_int,
    num_sets: usize,
    verify_crc: bool,
    writer_thread: sys::ScePthread,
    writer_started: bool,
}

static INIT_ONCE: Once = Once::new();
static ACTIVE: AtomicBool = AtomicBool::new(false);
static WRITES_ENABLED: AtomicBool = AtomicBool::new(true);
static WRITER_STOP: AtomicBool = AtomicBool::new(false);
static ACTIVE_READERS: AtomicUsize = AtomicUsize::new(0);
static QUEUED_COUNT: AtomicUsize = AtomicUsize::new(0);
static STATE: SyncCell<Option<CacheRuntime>> = SyncCell::new(None);
static ENTRIES: SyncCell<[DiskEntry; MAX_SLOTS]> = SyncCell::new([DiskEntry::EMPTY; MAX_SLOTS]);
static SLOT_GEN: [AtomicU32; MAX_SLOTS] = [const { AtomicU32::new(1) }; MAX_SLOTS];
static SET_LOCKS: [Mutex; SET_LOCK_STRIPES] = [const { Mutex::new() }; SET_LOCK_STRIPES];
static QUEUE_LOCK: Mutex = Mutex::new();
static QUEUE: SyncCell<WriteQueue> = SyncCell::new(WriteQueue::new());
static WRITER_BUF: SyncCell<[u8; BLOCK_SIZE]> = SyncCell::new([0u8; BLOCK_SIZE]);
static IO_LOCK: Mutex = Mutex::new();

static CLOCK: AtomicU32 = AtomicU32::new(1);
static STAT_HITS: AtomicU64 = AtomicU64::new(0);
static STAT_MISSES: AtomicU64 = AtomicU64::new(0);
static STAT_DROPPED: AtomicU64 = AtomicU64::new(0);
static STAT_BYTES_READ: AtomicU64 = AtomicU64::new(0);
static STAT_BYTES_WRITTEN: AtomicU64 = AtomicU64::new(0);

const CRC32_TABLE: [u32; 256] = {
    let mut table = [0u32; 256];
    let mut i = 0usize;
    while i < 256 {
        let mut crc = i as u32;
        let mut bit = 0;
        while bit < 8 {
            if (crc & 1) != 0 {
                crc = (crc >> 1) ^ 0xEDB8_8320;
            } else {
                crc >>= 1;
            }
            bit += 1;
        }
        table[i] = crc;
        i += 1;
    }
    table
};

#[inline]
fn crc32_compute(data: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    let mut i = 0usize;
    while i < data.len() {
        let idx = ((crc ^ u32::from(data[i])) & 0xFF) as usize;
        crc = (crc >> 8) ^ CRC32_TABLE[idx];
        i += 1;
    }
    !crc
}

#[inline]
fn make_key(volume: u32, block_idx: u64) -> Option<u64> {
    if volume > u32::from(u16::MAX) || block_idx > MAX_TRACKED_BLOCK_IDX {
        return None;
    }
    Some((u64::from(volume) << 45) | block_idx)
}

#[inline]
fn set_index_for(volume: u32, block_idx: u64, num_sets: usize) -> usize {
    let mut x = (u64::from(volume) << 40) ^ block_idx;
    x ^= x >> 33;
    x = x.wrapping_mul(0xFF51_AFD7_ED55_8CCD);
    x ^= x >> 33;
    x = x.wrapping_mul(0xC4CE_B9FE_1A85_EC53);
    x ^= x >> 33;
    (((x as u128) * (num_sets as u128)) >> 64) as usize
}

fn compute_num_sets(max_bytes: u64) -> usize {
    if max_bytes < MIN_MAX_BYTES {
        return 0;
    }
    let clamped = max_bytes.min(MAX_MAX_BYTES);
    let sets = (clamped / (WAYS as u64 * BLOCK_SIZE as u64)) as usize;
    sets.clamp(1, MAX_SETS)
}

fn pread_all(fd: c_int, mut dst: &mut [u8], mut offset: u64) -> bool {
    while !dst.is_empty() {
        let n = unsafe {
            sys::real_physical_pread(fd, dst.as_mut_ptr().cast(), dst.len(), offset as i64)
        };
        if n > 0 && (n as usize) <= dst.len() {
            offset += n as u64;
            dst = &mut dst[n as usize..];
        } else if n < 0 && sys::errno() == EINTR {
            continue;
        } else {
            return false;
        }
    }
    true
}

fn pwrite_all(fd: c_int, mut src: &[u8], mut offset: u64) -> bool {
    while !src.is_empty() {
        let n = unsafe {
            sys::real_physical_pwrite(fd, src.as_ptr().cast(), src.len(), offset as i64)
        };
        if n > 0 && (n as usize) <= src.len() {
            offset += n as u64;
            src = &src[n as usize..];
        } else if n < 0 && sys::errno() == EINTR {
            continue;
        } else {
            return false;
        }
    }
    true
}

fn file_size(fd: c_int) -> Option<u64> {
    let mut st = [0u8; 120];
    if unsafe { sys::real_physical_fstat(fd, st.as_mut_ptr().cast()) } != 0 {
        return None;
    }
    let mut b8 = [0u8; 8];
    b8.copy_from_slice(&st[72..80]);
    let sz = i64::from_le_bytes(b8);
    if sz < 0 {
        return None;
    }
    Some(sz as u64)
}

fn build_header(num_sets: usize, archive_id: &[u8; 16]) -> [u8; HEADER_SIZE] {
    let mut h = [0u8; HEADER_SIZE];
    h[0..8].copy_from_slice(HEADER_MAGIC);
    h[8..12].copy_from_slice(&HEADER_VERSION.to_le_bytes());
    h[12..16].copy_from_slice(&(BLOCK_SIZE as u32).to_le_bytes());
    h[16..20].copy_from_slice(&(num_sets as u32).to_le_bytes());
    h[20..24].copy_from_slice(&(WAYS as u32).to_le_bytes());
    h[24..40].copy_from_slice(archive_id);
    let crc = crc32_compute(&h[0..40]);
    h[40..44].copy_from_slice(&crc.to_le_bytes());
    h
}

fn header_matches(h: &[u8; HEADER_SIZE], num_sets: usize, archive_id: &[u8; 16]) -> bool {
    if &h[0..8] != HEADER_MAGIC {
        return false;
    }
    let mut b4 = [0u8; 4];
    b4.copy_from_slice(&h[8..12]);
    if u32::from_le_bytes(b4) != HEADER_VERSION {
        return false;
    }
    b4.copy_from_slice(&h[12..16]);
    if u32::from_le_bytes(b4) != BLOCK_SIZE as u32 {
        return false;
    }
    b4.copy_from_slice(&h[16..20]);
    if u32::from_le_bytes(b4) != num_sets as u32 {
        return false;
    }
    b4.copy_from_slice(&h[20..24]);
    if u32::from_le_bytes(b4) != WAYS as u32 {
        return false;
    }
    if &h[24..40] != archive_id {
        return false;
    }
    b4.copy_from_slice(&h[40..44]);
    u32::from_le_bytes(b4) == crc32_compute(&h[0..40])
}

#[inline(never)]
fn load_existing_entries(fd: c_int, slot_count: usize) -> (bool, usize, u32) {
    let entries = unsafe { &mut *ENTRIES.get() };
    let mut buf = [0u8; 4096];
    let entries_per_chunk = 4096 / ENTRY_SIZE;
    let mut loaded = 0usize;
    let mut valid_count = 0usize;
    let mut max_clock = 1u32;

    while loaded < slot_count {
        let batch = (slot_count - loaded).min(entries_per_chunk);
        let byte_len = batch * ENTRY_SIZE;
        let offset = (HEADER_SIZE + loaded * ENTRY_SIZE) as u64;
        if !pread_all(fd, &mut buf[..byte_len], offset) {
            return (false, 0, 1);
        }
        let mut i = 0usize;
        while i < batch {
            let mut raw = [0u8; ENTRY_SIZE];
            raw.copy_from_slice(&buf[i * ENTRY_SIZE..(i + 1) * ENTRY_SIZE]);
            let mut ent = DiskEntry::from_bytes(&raw);
            if ent.is_valid() {
                valid_count += 1;
                if ent.last_use >= max_clock {
                    max_clock = ent.last_use.saturating_add(1);
                }
            } else {
                ent = DiskEntry::EMPTY;
            }
            entries[loaded + i] = ent;
            SLOT_GEN[loaded + i].store(1, Ordering::Relaxed);
            i += 1;
        }
        loaded += batch;
    }
    (true, valid_count, max_clock)
}

#[inline(never)]
fn flush_all_entries(fd: c_int, slot_count: usize) {
    let entries = unsafe { &*ENTRIES.get() };
    let mut buf = [0u8; 4096];
    let entries_per_chunk = 4096 / ENTRY_SIZE;
    let mut saved = 0usize;
    while saved < slot_count {
        let batch = (slot_count - saved).min(entries_per_chunk);
        let mut i = 0usize;
        while i < batch {
            buf[i * ENTRY_SIZE..(i + 1) * ENTRY_SIZE]
                .copy_from_slice(&entries[saved + i].to_bytes());
            i += 1;
        }
        if !pwrite_all(
            fd,
            &buf[..batch * ENTRY_SIZE],
            (HEADER_SIZE + saved * ENTRY_SIZE) as u64,
        ) {
            break;
        }
        saved += batch;
    }
}

#[inline(never)]
fn reset_index_file(fd: c_int, num_sets: usize, archive_id: &[u8; 16]) -> bool {
    let slot_count = num_sets * WAYS;
    let total_bytes = (HEADER_SIZE + slot_count * ENTRY_SIZE) as i64;
    if unsafe { sys::real_physical_ftruncate(fd, 0) } != 0 {
        return false;
    }
    if unsafe { sys::real_physical_ftruncate(fd, total_bytes) } != 0 {
        return false;
    }
    let header = build_header(num_sets, archive_id);
    if !pwrite_all(fd, &header, 0) {
        return false;
    }
    let entries = unsafe { &mut *ENTRIES.get() };
    let mut i = 0usize;
    while i < slot_count {
        entries[i] = DiskEntry::EMPTY;
        SLOT_GEN[i].store(1, Ordering::Relaxed);
        i += 1;
    }
    let _ = unsafe { sys::real_physical_fsync(fd) };
    true
}

#[inline]
fn persist_entry(index_fd: c_int, slot_idx: usize, entry: DiskEntry) -> bool {
    let raw = entry.to_bytes();
    let off = (HEADER_SIZE + slot_idx * ENTRY_SIZE) as u64;
    pwrite_all(index_fd, &raw, off)
}

#[inline]
fn next_tick() -> u32 {
    let t = CLOCK.fetch_add(1, Ordering::Relaxed);
    if t == 0 {
        CLOCK.fetch_add(1, Ordering::Relaxed)
    } else {
        t
    }
}

fn commit_block(rt: &CacheRuntime, key: u64, set: usize, data: &[u8; BLOCK_SIZE]) -> bool {
    if !ACTIVE.load(Ordering::Acquire) || !WRITES_ENABLED.load(Ordering::Acquire) {
        return false;
    }
    let crc = if rt.verify_crc { crc32_compute(data) } else { 0 };
    let entries = unsafe { &mut *ENTRIES.get() };
    let stripe = &SET_LOCKS[set & (SET_LOCK_STRIPES - 1)];
    let base_slot = set * WAYS;

    let (slot_idx, was_valid) = {
        let _g = stripe.lock();
        if !ACTIVE.load(Ordering::Acquire) || !WRITES_ENABLED.load(Ordering::Acquire) {
            return false;
        }

        let mut victim_way = usize::MAX;
        let mut oldest_tick = u32::MAX;
        let mut way = 0usize;
        while way < WAYS {
            let ent = entries[base_slot + way];
            if ent.key() == key && ent.is_busy() {
                if ent.is_valid() {
                    entries[base_slot + way].tag |= TAG_REF;
                    entries[base_slot + way].last_use = next_tick();
                }
                return true;
            }
            if !ent.is_busy() {
                victim_way = way;
                break;
            }
            if ent.is_valid() {
                if (ent.tag & TAG_REF) != 0 {
                    // Second-chance: clear reference bit before evicting hot block
                    entries[base_slot + way].tag &= !TAG_REF;
                } else if ent.last_use <= oldest_tick {
                    oldest_tick = ent.last_use;
                    victim_way = way;
                }
            }
            way += 1;
        }

        if victim_way == usize::MAX {
            way = 0;
            while way < WAYS {
                let ent = entries[base_slot + way];
                if ent.is_valid() && ent.last_use <= oldest_tick {
                    oldest_tick = ent.last_use;
                    victim_way = way;
                }
                way += 1;
            }
        }

        if victim_way == usize::MAX {
            return false;
        }

        let idx = base_slot + victim_way;
        let prev_valid = entries[idx].is_valid();
        // Bump slot generation before mutating slot to prevent ABA reads
        SLOT_GEN[idx].fetch_add(1, Ordering::AcqRel);
        entries[idx] = DiskEntry {
            tag: key | TAG_WRITING,
            last_use: 0,
            crc32: 0,
        };
        (idx, prev_valid)
    };

    let disk_off = (slot_idx as u64) << BLOCK_SHIFT;
    let final_tag = TAG_VALID | key;
    let cleared = !was_valid || persist_entry(rt.index_fd, slot_idx, DiskEntry::EMPTY);
    let ok = cleared
        && pwrite_all(rt.data_fd, data, disk_off)
        && persist_entry(
            rt.index_fd,
            slot_idx,
            DiskEntry {
                tag: final_tag,
                last_use: next_tick(),
                crc32: crc,
            },
        );

    let _g = stripe.lock();
    SLOT_GEN[slot_idx].fetch_add(1, Ordering::AcqRel);
    if ok && ACTIVE.load(Ordering::Acquire) {
        entries[slot_idx] = DiskEntry {
            tag: final_tag,
            last_use: next_tick(),
            crc32: crc,
        };
        STAT_BYTES_WRITTEN.fetch_add(BLOCK_SIZE as u64, Ordering::Relaxed);
        true
    } else {
        entries[slot_idx] = DiskEntry::EMPTY;
        if !ok {
            // Stop further cache writes cleanly (e.g. ENOSPC / disk full) while network reads continue
            WRITES_ENABLED.store(false, Ordering::Release);
        }
        false
    }
}

extern "C" fn writer_worker(_arg: *mut c_void) -> *mut c_void {
    let local_buf = unsafe { &mut *WRITER_BUF.get() };
    loop {
        if QUEUED_COUNT.load(Ordering::Acquire) == 0 {
            if WRITER_STOP.load(Ordering::Acquire) {
                break;
            }
            unsafe {
                let _ = sys::sceKernelUsleep(2000);
            }
            continue;
        }

        let job_meta = {
            let _qg = QUEUE_LOCK.lock();
            let q = unsafe { &mut *QUEUE.get() };
            if q.count == 0 {
                None
            } else {
                let idx = q.head;
                let key = q.jobs[idx].key;
                let set = q.jobs[idx].set;
                local_buf.copy_from_slice(&q.jobs[idx].data);
                q.head = (idx + 1) % WRITE_QUEUE_LEN;
                q.count -= 1;
                QUEUED_COUNT.store(q.count, Ordering::Release);
                Some((key, set))
            }
        };

        if let Some((key, set)) = job_meta {
            if let Some(rt) = unsafe { (&*STATE.get()).as_ref() } {
                let _ = commit_block(rt, key, set, local_buf);
            }
        }
    }
    ptr::null_mut()
}

fn enqueue_block(rt: &CacheRuntime, key: u64, set: usize, data: &[u8]) {
    if !WRITES_ENABLED.load(Ordering::Acquire) || !rt.writer_started {
        STAT_DROPPED.fetch_add(1, Ordering::Relaxed);
        return;
    }
    let _qg = QUEUE_LOCK.lock();
    let q = unsafe { &mut *QUEUE.get() };
    let mut i = 0usize;
    let mut idx = q.head;
    while i < q.count {
        if q.jobs[idx].key == key {
            return;
        }
        idx = (idx + 1) % WRITE_QUEUE_LEN;
        i += 1;
    }
    if q.count >= WRITE_QUEUE_LEN {
        STAT_DROPPED.fetch_add(1, Ordering::Relaxed);
        return;
    }
    let tail = q.tail;
    q.jobs[tail].key = key;
    q.jobs[tail].set = set;
    let n = data.len().min(BLOCK_SIZE);
    q.jobs[tail].data[..n].copy_from_slice(&data[..n]);
    if n < BLOCK_SIZE {
        q.jobs[tail].data[n..BLOCK_SIZE].fill(0);
    }
    q.tail = (tail + 1) % WRITE_QUEUE_LEN;
    q.count += 1;
    QUEUED_COUNT.store(q.count, Ordering::Release);
}

#[inline(never)]
fn init_storage(cfg: &Config, index: &ZstdIndex) {
    if !cfg.cache.enabled {
        return;
    }
    let num_sets = compute_num_sets(cfg.cache.max_bytes);
    if num_sets == 0 {
        return;
    }
    let mk_rc = unsafe { sys::real_posix_mkdir(c"/app0/.bnet-cache".as_ptr(), 0o755) };
    if mk_rc != 0 && sys::errno() != EEXIST {
        logf(
            cfg,
            format_args!(
                "BNET CACHE disabled: mkdir /app0/.bnet-cache errno={}\n",
                sys::errno()
            ),
        );
        return;
    }

    let index_fd = unsafe {
        sys::real_posix_open(
            c"/app0/.bnet-cache/index.bin".as_ptr(),
            O_RDWR_CREAT,
            0o644,
        )
    };
    if index_fd < 0 {
        logf(
            cfg,
            format_args!(
                "BNET CACHE disabled: index.bin open errno={}\n",
                sys::errno()
            ),
        );
        return;
    }

    let mut data_fd = unsafe {
        sys::real_posix_open(
            c"/app0/.bnet-cache/data.bin".as_ptr(),
            O_RDWR_CREAT,
            0o644,
        )
    };
    if data_fd < 0 {
        unsafe {
            sys::real_physical_close(index_fd);
        }
        logf(
            cfg,
            format_args!(
                "BNET CACHE disabled: data.bin open errno={}\n",
                sys::errno()
            ),
        );
        return;
    }

    let slot_count = num_sets * WAYS;
    let expected_index_len = (HEADER_SIZE + slot_count * ENTRY_SIZE) as u64;
    let archive_id = index.archive_id();
    let mut header = [0u8; HEADER_SIZE];

    let warm = file_size(index_fd).is_some_and(|sz| sz == expected_index_len)
        && file_size(data_fd).is_some()
        && pread_all(index_fd, &mut header, 0)
        && header_matches(&header, num_sets, archive_id);

    let (ok, valid_blocks, max_clock) = if warm {
        let (ok, valid_count, clk) = load_existing_entries(index_fd, slot_count);
        if ok {
            (true, valid_count, clk)
        } else {
            unsafe {
                sys::real_physical_close(data_fd);
            }
            data_fd = unsafe {
                sys::real_posix_open(
                    c"/app0/.bnet-cache/data.bin".as_ptr(),
                    O_RDWR_CREAT_TRUNC,
                    0o644,
                )
            };
            if data_fd < 0 {
                unsafe {
                    sys::real_physical_close(index_fd);
                }
                return;
            }
            (reset_index_file(index_fd, num_sets, archive_id), 0, 1)
        }
    } else {
        unsafe {
            sys::real_physical_close(data_fd);
        }
        data_fd = unsafe {
            sys::real_posix_open(
                c"/app0/.bnet-cache/data.bin".as_ptr(),
                O_RDWR_CREAT_TRUNC,
                0o644,
            )
        };
        if data_fd < 0 {
            unsafe {
                sys::real_physical_close(index_fd);
            }
            return;
        }
        (reset_index_file(index_fd, num_sets, archive_id), 0, 1)
    };

    if !ok {
        unsafe {
            sys::real_physical_close(data_fd);
            sys::real_physical_close(index_fd);
        }
        log(cfg, b"BNET CACHE disabled: index initialization failed\n");
        return;
    }

    CLOCK.store(max_clock, Ordering::Relaxed);
    WRITES_ENABLED.store(true, Ordering::Release);
    WRITER_STOP.store(false, Ordering::Release);
    QUEUED_COUNT.store(0, Ordering::Release);

    unsafe {
        *STATE.get() = Some(CacheRuntime {
            index_fd,
            data_fd,
            num_sets,
            verify_crc: cfg.cache.verify_crc,
            writer_thread: ptr::null_mut(),
            writer_started: false,
        });
    }
    ACTIVE.store(true, Ordering::Release);

    let mut thread: sys::ScePthread = ptr::null_mut();
    let rc = unsafe {
        sys::real_pthread_create(
            &mut thread,
            ptr::null(),
            writer_worker,
            ptr::null_mut(),
            c"bnet-cache-wr".as_ptr(),
        )
    };
    if rc == 0 {
        if let Some(rt) = unsafe { (&mut *STATE.get()).as_mut() } {
            rt.writer_thread = thread;
            rt.writer_started = true;
        }
    } else {
        WRITES_ENABLED.store(false, Ordering::Release);
    }

    let cap_mib = (slot_count as u64 * BLOCK_SIZE as u64) / (1024 * 1024);
    logf(
        cfg,
        format_args!(
            "BNET CACHE ready cap={}MiB sets={} warm_blocks={} async={} mode={}\n",
            cap_mib,
            num_sets,
            valid_blocks,
            u8::from(rc == 0),
            if warm { "warm" } else { "fresh" }
        ),
    );
}

#[inline]
fn ensure_ready(cfg: &Config, index: &ZstdIndex) -> Option<&'static CacheRuntime> {
    if !cfg.cache.enabled {
        return None;
    }
    INIT_ONCE.call_once(|| init_storage(cfg, index));
    if !ACTIVE.load(Ordering::Acquire) {
        return None;
    }
    unsafe { (&*STATE.get()).as_ref() }
}

struct ReaderGuard;

impl ReaderGuard {
    #[inline]
    fn enter() -> Option<Self> {
        ACTIVE_READERS.fetch_add(1, Ordering::AcqRel);
        if !ACTIVE.load(Ordering::Acquire) {
            ACTIVE_READERS.fetch_sub(1, Ordering::Release);
            return None;
        }
        Some(Self)
    }
}

impl Drop for ReaderGuard {
    #[inline]
    fn drop(&mut self) {
        ACTIVE_READERS.fetch_sub(1, Ordering::Release);
    }
}

/// Attempts a single local SSD block read under ReaderGuard so shutdown never
/// closes file descriptors mid-pread and network calls never block shutdown.
#[inline]
fn try_read_cached_block(
    rt: &CacheRuntime,
    entries: &mut [DiskEntry; MAX_SLOTS],
    key: u64,
    set: usize,
    block_valid_len: usize,
    copy_start: usize,
    copy_end: usize,
    dst: &mut [u8],
    scratch: &mut [u8; BLOCK_SIZE],
) -> bool {
    let Some(_guard) = ReaderGuard::enter() else {
        return false;
    };
    let stripe = &SET_LOCKS[set & (SET_LOCK_STRIPES - 1)];
    let base_slot = set * WAYS;

    let matched = {
        let _g = stripe.lock();
        if !ACTIVE.load(Ordering::Acquire) {
            return false;
        }
        let mut found = None;
        let mut way = 0usize;
        while way < WAYS {
            let slot_idx = base_slot + way;
            let ent = entries[slot_idx];
            if ent.is_valid() && ent.key() == key {
                entries[slot_idx].tag |= TAG_REF;
                entries[slot_idx].last_use = next_tick();
                let gen = SLOT_GEN[slot_idx].load(Ordering::Acquire);
                found = Some((slot_idx, ent.crc32, gen));
                break;
            }
            way += 1;
        }
        found
    };

    let Some((slot_idx, expected_crc, gen_before)) = matched else {
        return false;
    };

    let disk_off = (slot_idx as u64) << BLOCK_SHIFT;
    let full_block = copy_start == 0 && copy_end == block_valid_len;
    let read_buf = if full_block {
        &mut dst[..block_valid_len]
    } else {
        &mut scratch[..block_valid_len]
    };

    if !pread_all(rt.data_fd, read_buf, disk_off) {
        return false;
    }

    let mut still_valid = {
        let _g = stripe.lock();
        ACTIVE.load(Ordering::Acquire)
            && SLOT_GEN[slot_idx].load(Ordering::Acquire) == gen_before
            && entries[slot_idx].is_valid()
            && entries[slot_idx].key() == key
    };

    if still_valid && rt.verify_crc {
        if crc32_compute(read_buf) != expected_crc {
            let _g = stripe.lock();
            if SLOT_GEN[slot_idx].load(Ordering::Acquire) == gen_before
                && entries[slot_idx].key() == key
            {
                SLOT_GEN[slot_idx].fetch_add(1, Ordering::AcqRel);
                entries[slot_idx] = DiskEntry::EMPTY;
                let _ = persist_entry(rt.index_fd, slot_idx, DiskEntry::EMPTY);
            }
            still_valid = false;
        }
    }

    if !still_valid {
        return false;
    }

    if !full_block {
        dst.copy_from_slice(&scratch[copy_start..copy_end]);
    }
    STAT_HITS.fetch_add(1, Ordering::Relaxed);
    STAT_BYTES_READ.fetch_add(dst.len() as u64, Ordering::Relaxed);
    true
}

#[inline(never)]
pub(super) fn read_through<F>(
    cfg: &Config,
    index: &ZstdIndex,
    volume: u32,
    offset: u64,
    out: &mut [u8],
    scratch: &mut [u8; BLOCK_SIZE],
    mut fetch_fn: F,
) -> Result<()>
where
    F: FnMut(u64, &mut [u8]) -> Result<()>,
{
    if out.is_empty() {
        return Ok(());
    }
    let expected = index.volume_size(volume)?;
    let end = offset
        .checked_add(out.len() as u64)
        .filter(|&e| e <= expected)
        .ok_or(Error::OutOfRange)?;

    let Some(rt) = ensure_ready(cfg, index) else {
        return fetch_fn(offset, out);
    };
    if !ACTIVE.load(Ordering::Acquire) {
        return fetch_fn(offset, out);
    }

    let first_block = offset >> BLOCK_SHIFT;
    let last_block = (end - 1) >> BLOCK_SHIFT;
    let entries = unsafe { &mut *ENTRIES.get() };

    let mut block_idx = first_block;
    let mut out_pos = 0usize;

    while block_idx <= last_block {
        let block_start = block_idx << BLOCK_SHIFT;
        let block_valid_len = (expected - block_start).min(BLOCK_SIZE as u64) as usize;
        let copy_start = (offset.max(block_start) - block_start) as usize;
        let copy_end = (end.min(block_start + block_valid_len as u64) - block_start) as usize;
        let copy_len = copy_end - copy_start;

        if let Some(key) = make_key(volume, block_idx) {
            let set = set_index_for(volume, block_idx, rt.num_sets);
            if try_read_cached_block(
                rt,
                entries,
                key,
                set,
                block_valid_len,
                copy_start,
                copy_end,
                &mut out[out_pos..out_pos + copy_len],
                scratch,
            ) {
                out_pos += copy_len;
                block_idx += 1;
                continue;
            }
        }

        // Coalesce contiguous cache-missed blocks into a single network fetch
        // so large game reads stream at full wire speed without 64 KiB fragmentation.
        let miss_first_block = block_idx;
        let miss_net_start = block_start + copy_start as u64;
        let miss_out_start = out_pos;
        let mut miss_total_len = copy_len;
        let mut scan_block = block_idx + 1;

        while scan_block <= last_block {
            let s_start = scan_block << BLOCK_SHIFT;
            let s_valid = (expected - s_start).min(BLOCK_SIZE as u64) as usize;
            let s_cstart = (offset.max(s_start) - s_start) as usize;
            let s_cend = (end.min(s_start + s_valid as u64) - s_start) as usize;
            let s_len = s_cend - s_cstart;

            let is_cached = if let Some(s_key) = make_key(volume, scan_block) {
                let s_set = set_index_for(volume, scan_block, rt.num_sets);
                let stripe = &SET_LOCKS[s_set & (SET_LOCK_STRIPES - 1)];
                let base_slot = s_set * WAYS;
                let _g = stripe.lock();
                if !ACTIVE.load(Ordering::Acquire) {
                    false
                } else {
                    let mut hit = false;
                    let mut w = 0usize;
                    while w < WAYS {
                        let ent = entries[base_slot + w];
                        if ent.is_valid() && ent.key() == s_key {
                            hit = true;
                            break;
                        }
                        w += 1;
                    }
                    hit
                }
            } else {
                false
            };

            if is_cached {
                break;
            }
            miss_total_len += s_len;
            scan_block += 1;
        }

        fetch_fn(
            miss_net_start,
            &mut out[miss_out_start..miss_out_start + miss_total_len],
        )?;

        let writes_ok = ACTIVE.load(Ordering::Acquire) && WRITES_ENABLED.load(Ordering::Acquire);
        let mut cur_b = miss_first_block;
        let mut cur_out = miss_out_start;
        while cur_b < scan_block {
            let b_start = cur_b << BLOCK_SHIFT;
            let b_valid = (expected - b_start).min(BLOCK_SIZE as u64) as usize;
            let c_start = (offset.max(b_start) - b_start) as usize;
            let c_end = (end.min(b_start + b_valid as u64) - b_start) as usize;
            let c_len = c_end - c_start;
            STAT_MISSES.fetch_add(1, Ordering::Relaxed);

            if writes_ok && c_start == 0 && c_end == b_valid {
                if let Some(b_key) = make_key(volume, cur_b) {
                    let b_set = set_index_for(volume, cur_b, rt.num_sets);
                    enqueue_block(rt, b_key, b_set, &out[cur_out..cur_out + c_len]);
                }
            }
            cur_out += c_len;
            cur_b += 1;
        }

        out_pos = miss_out_start + miss_total_len;
        block_idx = scan_block;
    }

    Ok(())
}

pub(super) fn shutdown(cfg: Option<&Config>) {
    let _io_g = IO_LOCK.lock();
    if !ACTIVE.swap(false, Ordering::AcqRel) {
        return;
    }
    WRITES_ENABLED.store(false, Ordering::Release);
    WRITER_STOP.store(true, Ordering::Release);

    let mut thread_to_join: sys::ScePthread = ptr::null_mut();
    if let Some(rt) = unsafe { (&mut *STATE.get()).as_mut() } {
        if rt.writer_started {
            thread_to_join = rt.writer_thread;
            rt.writer_started = false;
        }
    }
    if !thread_to_join.is_null() {
        unsafe {
            let _ = sys::real_pthread_join(thread_to_join, ptr::null_mut());
        }
    }

    // ReaderGuard only spans local pread_all calls (never network fetches),
    // so waiting deterministically for ACTIVE_READERS == 0 guarantees no reader
    // can ever touch closed file descriptors or cleared STATE.
    while ACTIVE_READERS.load(Ordering::Acquire) != 0 {
        unsafe {
            let _ = sys::sceKernelUsleep(500);
        }
    }

    for stripe in &SET_LOCKS {
        let _g = stripe.lock();
    }

    if let Some(rt) = unsafe { (&mut *STATE.get()).take() } {
        flush_all_entries(rt.index_fd, rt.num_sets * WAYS);
        unsafe {
            let _ = sys::real_physical_fsync(rt.data_fd);
            let _ = sys::real_physical_fsync(rt.index_fd);
            let _ = sys::real_physical_close(rt.data_fd);
            let _ = sys::real_physical_close(rt.index_fd);
        }
    }
    if let Some(c) = cfg {
        logf(
            c,
            format_args!(
                "BNET CACHE shutdown hits={} misses={} dropped={} read_kib={} written_kib={}\n",
                STAT_HITS.load(Ordering::Relaxed),
                STAT_MISSES.load(Ordering::Relaxed),
                STAT_DROPPED.load(Ordering::Relaxed),
                STAT_BYTES_READ.load(Ordering::Relaxed) / 1024,
                STAT_BYTES_WRITTEN.load(Ordering::Relaxed) / 1024,
            ),
        );
    }
}
