//! Offline SSD preparation using the runtime's existing BSSD0001 files.
//!
//! The caller owns lifecycle and CONTROL authorization. This module
//! owns physical file exclusion, source validation, space measurement,
//! append-only publication and recovery. No DATA socket is used here.

use std::{
    collections::BTreeSet,
    fs::{self, File, OpenOptions},
    io,
    os::fd::AsRawFd,
    os::unix::fs::{FileExt, MetadataExt, OpenOptionsExt},
    path::{Path, PathBuf},
};

const BLOCK: u64 = 256 * 1024;
const HEADER: usize = 24;
const RECORD: usize = 16;
const MAX_SLOTS: u32 = 65_536;
const ROOT_BYTES: usize = 1024;
const RESERVE: u64 = 256 * 1024 * 1024;
const MIN_FREE: u64 = RESERVE + BLOCK + RECORD as u64;

type Stamp = [u64; 7];

fn error(message: &str) -> io::Error {
    io::Error::other(message)
}

fn check(allowed: &dyn Fn() -> bool) -> io::Result<()> {
    if allowed() {
        Ok(())
    } else {
        Err(error("SSD preparation cancelled"))
    }
}

fn stamp(m: &fs::Metadata) -> Stamp {
    [
        m.size(),
        m.dev(),
        m.ino(),
        m.mtime() as u64,
        m.mtime_nsec() as u64,
        m.ctime() as u64,
        m.ctime_nsec() as u64,
    ]
}

fn crc32(bytes: &[u8]) -> u32 {
    let mut crc = !0u32;

    for &byte in bytes {
        crc ^= u32::from(byte);

        for _ in 0..8 {
            let mask = 0u32.wrapping_sub(crc & 1);
            crc = (crc >> 1) ^ (0xedb8_8320 & mask);
        }
    }

    !crc
}

fn word(bytes: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap())
}

fn directory(path: &Path) -> io::Result<()> {
    let m = fs::symlink_metadata(path)?;

    if !m.is_dir()
        || m.file_type().is_symlink()
        || fs::canonicalize(path)? != path
    {
        return Err(error("Unsafe SSD preparation directory"));
    }

    Ok(())
}

fn open_regular(path: &Path, write: bool) -> io::Result<File> {
    match fs::symlink_metadata(path) {
        Ok(m) if !m.is_file() || m.nlink() != 1 => {
            return Err(error("Unsafe cache or source file"));
        }
        Ok(_) => {}
        Err(e) if write && e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err(e),
    }

    let file = OpenOptions::new()
        .read(true)
        .write(write)
        .create(write)
        .truncate(false)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .mode(0o644)
        .open(path)?;

    let actual = file.metadata()?;
    let named = fs::symlink_metadata(path)?;

    if !actual.is_file()
        || !named.is_file()
        || actual.nlink() != 1
        || named.nlink() != 1
        || actual.dev() != named.dev()
        || actual.ino() != named.ino()
    {
        return Err(error("Cache or source changed while opening"));
    }

    Ok(file)
}

fn lock_cache(app0: &Path) -> io::Result<File> {
    let owner = open_regular(&app0.join("banana-ssd.lock"), true)?;

    let result = unsafe {
        libc::flock(
            owner.as_raw_fd(),
            libc::LOCK_EX | libc::LOCK_NB,
        )
    };

    if result != 0 {
        return Err(io::Error::last_os_error());
    }

    Ok(owner)
}

fn resize_synced(file: &File, len: u64) -> io::Result<()> {
    file.set_len(len)?;
    file.sync_all()
}

fn available(file: &File) -> Option<u64> {
    let mut stat: libc::statfs = unsafe { std::mem::zeroed() };

    if unsafe { libc::fstatfs(file.as_raw_fd(), &mut stat) } != 0 {
        return None;
    }

    let size = u64::try_from(stat.f_bsize).ok()?;
    let total = u64::try_from(stat.f_blocks).ok()?;
    let blocks = u64::try_from(i128::from(stat.f_bavail).max(0)).ok()?;

    if size == 0 || blocks > total {
        return None;
    }

    let bytes = size.checked_mul(blocks)?;

    (bytes != u64::MAX).then_some(bytes)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Record {
    pub(crate) volume: u16,
    pub(crate) block: u32,
    pub(crate) length: u32,
    pub(crate) crc: u32,
}

impl Record {
    pub(crate) fn encode(&self) -> [u8; RECORD] {
        let mut b = [0; RECORD];
        b[0..2].copy_from_slice(&self.volume.to_le_bytes());
        b[4..8].copy_from_slice(&self.block.to_le_bytes());
        b[8..12].copy_from_slice(&self.length.to_le_bytes());
        b[12..16].copy_from_slice(&self.crc.to_le_bytes());
        b
    }

    fn decode(b: &[u8; RECORD]) -> Option<Self> {
        let r = Self {
            volume: u16::from_le_bytes([b[0], b[1]]),
            block: word(b, 4),
            length: word(b, 8),
            crc: word(b, 12),
        };

        (b[2] == 0
            && b[3] == 0
            && r.block < (1 << 24)
            && r.length > 0
            && u64::from(r.length) <= BLOCK)
            .then_some(r)
    }
}

/// Constructed from the Manager's already verified BREP0001 plan.
/// Production callers must obtain that plan through split_plan().
pub(crate) struct VerifiedReplica {
    root: PathBuf,
    archive: [u8; 16],
    stamps: Vec<Stamp>,
}

impl VerifiedReplica {
    pub(crate) fn archive_id(&self) -> [u8; 16] {
        self.archive
    }

    pub(crate) fn from_plan(
        plan: &[u8],
        archive: [u8; 16],
    ) -> io::Result<Self> {
        let result = Self::decode_plan(plan, archive)?;

        if !(0..=7).any(|i| {
            result.root.starts_with(format!("/mnt/usb{i}"))
        }) {
            return Err(error("Replica is not a USB source"));
        }

        directory(&result.root)?;
        Ok(result)
    }

    fn decode_plan(
        plan: &[u8],
        archive: [u8; 16],
    ) -> io::Result<Self> {
        if plan.len() < 32 + 2 + ROOT_BYTES
            || &plan[..8] != b"BREP0001"
            || plan[12..16] != [1, 0, 0, 0]
            || plan[16..32] != archive
        {
            return Err(error("Invalid SSD replica identity"));
        }

        let count = word(plan, 8) as usize;
        let base = 32 + 2 + ROOT_BYTES;

        if count == 0
            || count > 4096
            || plan.len() != base + count * 56
        {
            return Err(error("Invalid replica volume count"));
        }

        let len = u16::from_le_bytes([plan[32], plan[33]]) as usize;

        if len == 0
            || len > 960
            || plan[34..34 + len].contains(&0)
            || plan[34 + len..base].iter().any(|b| *b != 0)
        {
            return Err(error("Invalid replica path"));
        }

        let root = PathBuf::from(
            std::str::from_utf8(&plan[34..34 + len])
                .map_err(|_| error("Invalid replica path encoding"))?,
        );

        if !root.is_absolute() {
            return Err(error("Replica path is not absolute"));
        }

        let mut stamps = Vec::with_capacity(count);

        for row in plan[base..].chunks_exact(56) {
            let mut fields = [0u64; 7];

            for (i, dst) in fields.iter_mut().enumerate() {
                *dst = u64::from_le_bytes(
                    row[i * 8..i * 8 + 8].try_into().unwrap(),
                );
            }

            if !(65..=4_294_901_760).contains(&fields[0]) {
                return Err(error("Invalid packed volume size"));
            }

            stamps.push(fields);
        }

        Ok(Self {
            root,
            archive,
            stamps,
        })
    }

    fn length(&self, volume: u16, block: u32) -> Option<u32> {
        if block >= (1 << 24) {
            return None;
        }

        let size = self.stamps.get(volume as usize)?[0];
        let start = u64::from(block) * BLOCK;
        let len = size.checked_sub(start)?.min(BLOCK);

        (len != 0).then_some(len as u32)
    }

    fn read_block(
        &self,
        volume: u16,
        block: u32,
        allowed: &dyn Fn() -> bool,
    ) -> io::Result<Vec<u8>> {
        check(allowed)?;
        directory(&self.root)?;

        let len = self.length(volume, block)
            .ok_or_else(|| error("Block outside verified replica"))?;

        let expected = self.stamps[volume as usize];

        let path = self.root.join(
            format!("ampr_zstd-{volume:03}.pak"),
        );

        let source = open_regular(&path, false)?;

        if stamp(&source.metadata()?) != expected {
            return Err(error("USB replica changed since verification"));
        }

        let mut header = [0u8; 64];
        source.read_exact_at(&mut header, 0)?;

        let expected_crc = word(&header, 60);
        header[60..64].fill(0);

        if &header[..8] != b"AMPRZDT1"
            || header[24..40] != self.archive
            || word(&header, 16) != u32::from(volume)
            || word(&header, 20) != self.stamps.len() as u32
            || crc32(&header) != expected_crc
        {
            return Err(error("USB replica header mismatch"));
        }

        check(allowed)?;

        let mut bytes = vec![0; len as usize];

        source.read_exact_at(
            &mut bytes,
            u64::from(block) * BLOCK,
        )?;

        if stamp(&source.metadata()?) != expected
            || stamp(&fs::symlink_metadata(&path)?) != expected
        {
            return Err(error("USB replica changed during read"));
        }

        check(allowed)?;
        Ok(bytes)
    }
}

pub(crate) struct Cache {
    meta: File,
    data: File,
    archive: [u8; 16],
    sizes: Vec<u64>,
    records: Vec<Record>,
    keys: BTreeSet<(u16, u32)>,
    poisoned: bool,

    // The last field is dropped after the other file descriptors.
    // The stable physical lock file is never removed.
    _owner: File,
}

impl Cache {
    pub(crate) fn open(
        app0: &Path,
        source: &VerifiedReplica,
        allowed: &dyn Fn() -> bool,
    ) -> io::Result<Self> {
        check(allowed)?;
        directory(app0)?;

        let owner = lock_cache(app0)?;

        check(allowed)?;

        let meta = open_regular(&app0.join("banana-ssd.map"), true)?;
        let data = open_regular(&app0.join("banana-ssd.dat"), true)?;

        let dev = owner.metadata()?.dev();

        if meta.metadata()?.dev() != dev
            || data.metadata()?.dev() != dev
        {
            return Err(error("SSD files are on different filesystems"));
        }

        let meta_bytes = meta.metadata()?.len();
        let data_bytes = data.metadata()?.len();

        let mut want = [0u8; HEADER];
        want[..8].copy_from_slice(b"BSSD0001");
        want[8..].copy_from_slice(&source.archive);

        let mut records = Vec::new();
        let mut keys = BTreeSet::new();
        let mut end = 0u64;

        if meta_bytes == 0 && data_bytes == 0 {
            check(allowed)?;
            meta.write_all_at(&want, 0)?;
            meta.sync_all()?;
        } else {
            // The offline writer must not erase a foreign archive or
            // attempt to invent a missing archive identity.
            if meta_bytes < HEADER as u64 {
                return Err(error("Incomplete SSD archive identity"));
            }

            let mut existing = [0; HEADER];
            meta.read_exact_at(&mut existing, 0)?;

            if existing != want {
                return Err(error("SSD cache archive mismatch"));
            }

            let available = ((meta_bytes - HEADER as u64)
                / RECORD as u64)
                .min(u64::from(MAX_SLOTS));

            for slot in 0..available {
                check(allowed)?;

                let mut raw = [0; RECORD];

                meta.read_exact_at(
                    &mut raw,
                    HEADER as u64 + slot * RECORD as u64,
                )?;

                let Some(record) = Record::decode(&raw) else {
                    break;
                };

                if source.length(record.volume, record.block)
                    != Some(record.length)
                {
                    break;
                }

                let next_end =
                    slot * BLOCK + u64::from(record.length);

                if next_end > data_bytes
                    || !keys.insert((record.volume, record.block))
                {
                    break;
                }

                end = next_end;
                records.push(record);
            }

            check(allowed)?;

            let meta_end = HEADER as u64
                + records.len() as u64 * RECORD as u64;

            // Persist removal of invalid references before data truncation.
            if meta_bytes != meta_end {
                resize_synced(&meta, meta_end)?;
            }

            if data_bytes != end {
                resize_synced(&data, end)?;
            }
        }

        Ok(Self {
            meta,
            data,
            archive: source.archive,
            sizes: source.stamps.iter().map(|s| s[0]).collect(),
            records,
            keys,
            poisoned: false,
            _owner: owner,
        })
    }

    pub(crate) fn used_blocks(&self) -> u32 {
        self.records.len() as u32
    }

    pub(crate) fn free_bytes(&self) -> Option<u64> {
        Some(available(&self.meta)?.min(available(&self.data)?))
    }

    pub(crate) fn inventory_page(
        &self,
        start: u32,
        total: u32,
        out: &mut [u8],
    ) -> Option<usize> {
        if total > self.used_blocks()
            || start > total
            || out.len() % RECORD != 0
            || out.len() > 240 * RECORD
        {
            return None;
        }

        let rows = ((total - start) as usize)
            .min(out.len() / RECORD);

        for (i, dst) in out[..rows * RECORD]
            .chunks_exact_mut(RECORD)
            .enumerate()
        {
            dst.copy_from_slice(
                &self.records[start as usize + i].encode(),
            );
        }

        Some(rows * RECORD)
    }

    pub(crate) fn append(
        &mut self,
        source: &VerifiedReplica,
        volume: u16,
        block: u32,
        slot: u32,
        target_mib: u32,
        allowed: &dyn Fn() -> bool,
    ) -> io::Result<Record> {
        let room = self.free_bytes();

        self.append_with_room(
            source,
            volume,
            block,
            slot,
            target_mib,
            room,
            allowed,
        )
    }

    fn append_with_room(
        &mut self,
        source: &VerifiedReplica,
        volume: u16,
        block: u32,
        slot: u32,
        target_mib: u32,
        room: Option<u64>,
        allowed: &dyn Fn() -> bool,
    ) -> io::Result<Record> {
        check(allowed)?;

        if self.poisoned
            || self.archive != source.archive
            || self.sizes.len() != source.stamps.len()
            || self.sizes.iter().zip(&source.stamps)
                .any(|(a, b)| *a != b[0])
            || slot != self.used_blocks()
            || target_mib == 0
            || target_mib > MAX_SLOTS / 4
            || slot >= target_mib * 4
            || slot >= MAX_SLOTS
            || self.keys.contains(&(volume, block))
            || room.is_none_or(|n| n < MIN_FREE || n == u64::MAX)
        {
            return Err(error("SSD append not permitted"));
        }

        let bytes = source.read_block(volume, block, allowed)?;
        let crc = crc32(&bytes);

        check(allowed)?;

        let offset = u64::from(slot) * BLOCK;
        let meta_at = HEADER as u64
            + u64::from(slot) * RECORD as u64;

        // Any failure after writing starts requires reopening and
        // recovering the physical prefix before more writes.
        self.poisoned = true;

        self.data.write_all_at(&bytes, offset)?;
        self.data.sync_all()?;

        check(allowed)?;

        let mut verified = vec![0; bytes.len()];
        self.data.read_exact_at(&mut verified, offset)?;

        if verified != bytes || crc32(&verified) != crc {
            return Err(error("SSD physical readback mismatch"));
        }

        check(allowed)?;

        let record = Record {
            volume,
            block,
            length: bytes.len() as u32,
            crc,
        };

        // This is the publication boundary. Cancellation before it
        // leaves only an unadvertised data tail. Once publication
        // starts, finish syncing the record before reporting success.
        if let Err(e) = self.meta
            .write_all_at(&record.encode(), meta_at)
            .and_then(|_| self.meta.sync_all())
        {
            let _ = resize_synced(&self.meta, meta_at);
            return Err(e);
        }

        self.records.push(record);
        self.keys.insert((volume, block));
        self.poisoned = false;

        Ok(record)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    static NEXT: AtomicU64 = AtomicU64::new(0);

    struct Fixture {
        root: PathBuf,
        cache: PathBuf,
        usb: PathBuf,
        replica: VerifiedReplica,
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.root);
        }
    }

    fn fixture() -> Fixture {
        let root = std::env::temp_dir().join(format!(
            "monkey-ssd-prepare-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed),
        ));

        fs::create_dir(&root).unwrap();

        let root = fs::canonicalize(root).unwrap();
        let cache = root.join("cache");
        let usb = root.join("usb");

        fs::create_dir(&cache).unwrap();
        fs::create_dir(&usb).unwrap();

        let archive = [0x73; 16];
        let mut pak = vec![0x5a; BLOCK as usize + 17];
        let mut header = [0u8; 64];

        header[..8].copy_from_slice(b"AMPRZDT1");
        header[20..24].copy_from_slice(&1u32.to_le_bytes());
        header[24..40].copy_from_slice(&archive);

        let crc = crc32(&header);
        header[60..64].copy_from_slice(&crc.to_le_bytes());
        pak[..64].copy_from_slice(&header);

        let path = usb.join("ampr_zstd-000.pak");
        fs::write(&path, pak).unwrap();

        let mut plan = b"BREP0001".to_vec();

        plan.extend(1u32.to_le_bytes());
        plan.extend([1, 0, 0, 0]);
        plan.extend(archive);

        let name = usb.to_str().unwrap().as_bytes();
        plan.extend((name.len() as u16).to_le_bytes());
        plan.extend(name);
        plan.resize(34 + ROOT_BYTES, 0);

        for n in stamp(&fs::metadata(path).unwrap()) {
            plan.extend(n.to_le_bytes());
        }

        let replica =
            VerifiedReplica::decode_plan(&plan, archive).unwrap();

        // Synthetic host fixtures must not pass the production USB check.
        assert!(VerifiedReplica::from_plan(&plan, archive).is_err());

        Fixture {
            root,
            cache,
            usb,
            replica,
        }
    }

    fn append(cache: &mut Cache, f: &Fixture, block: u32) -> Record {
        let slot = cache.used_blocks();

        cache.append_with_room(
            &f.replica, 0, block, slot, 64,
            Some(MIN_FREE), &|| true,
        ).unwrap()
    }

    #[test]
    fn manager_cache_lock_excludes_second_writer() {
        let f = fixture();
        let owner = lock_cache(&f.cache).unwrap();

        assert!(Cache::open(&f.cache, &f.replica, &|| true).is_err());
        assert!(!f.cache.join("banana-ssd.map").exists());
        assert!(!f.cache.join("banana-ssd.dat").exists());

        drop(owner);

        let cache = Cache::open(
            &f.cache, &f.replica, &|| true,
        ).unwrap();

        assert_eq!(cache.used_blocks(), 0);
        assert!(Cache::open(&f.cache, &f.replica, &|| true).is_err());

        drop(cache);

        assert!(Cache::open(&f.cache, &f.replica, &|| true).is_ok());
    }

    #[test]
    fn manager_cache_copy_publishes_verified_record() {
        let f = fixture();

        let mut cache = Cache::open(
            &f.cache, &f.replica, &|| true,
        ).unwrap();

        let r = append(&mut cache, &f, 0);
        let short = append(&mut cache, &f, 1);

        assert_eq!(r.length, BLOCK as u32);
        assert_eq!(short.length, 17);
        assert_eq!(cache.used_blocks(), 2);

        let mut page = [0; 32];

        assert_eq!(
            cache.inventory_page(0, 2, &mut page),
            Some(32),
        );

        assert_eq!(&page[..16], &r.encode());
        assert_eq!(&page[16..], &short.encode());

        let data = fs::read(
            f.cache.join("banana-ssd.dat"),
        ).unwrap();

        let original = fs::read(
            f.usb.join("ampr_zstd-000.pak"),
        ).unwrap();

        assert_eq!(data, original);
        assert_eq!(r.crc, crc32(&original[..BLOCK as usize]));
        assert_eq!(short.crc, crc32(&original[BLOCK as usize..]));

        drop(cache);

        let recovered = Cache::open(
            &f.cache, &f.replica, &|| true,
        ).unwrap();

        assert_eq!(recovered.used_blocks(), 2);
    }

    #[test]
    fn manager_cache_cancel_does_not_publish() {
        let f = fixture();

        let mut cache = Cache::open(
            &f.cache, &f.replica, &|| true,
        ).unwrap();

        let data = f.cache.join("banana-ssd.dat");

        // Cancel only after copying has physically modified the data
        // file, but before the corresponding map record is published.
        let allowed = || fs::metadata(&data).unwrap().len() == 0;

        assert!(cache.append_with_room(
            &f.replica, 0, 0, 0, 64,
            Some(MIN_FREE), &allowed,
        ).is_err());

        assert_eq!(cache.used_blocks(), 0);
        assert_eq!(
            fs::metadata(f.cache.join("banana-ssd.map"))
                .unwrap().len(),
            HEADER as u64,
        );

        assert!(fs::metadata(&data).unwrap().len() > 0);

        drop(cache);

        let recovered = Cache::open(
            &f.cache, &f.replica, &|| true,
        ).unwrap();

        assert_eq!(recovered.used_blocks(), 0);
        assert_eq!(fs::metadata(data).unwrap().len(), 0);
    }

    #[test]
    fn manager_cache_recovery_drops_uncommitted_tail() {
        let f = fixture();

        let mut cache = Cache::open(
            &f.cache, &f.replica, &|| true,
        ).unwrap();

        let record = append(&mut cache, &f, 0);

        // Duplicate record and unmatched physical tail.
        cache.meta.write_all_at(
            &record.encode(), (HEADER + RECORD) as u64,
        ).unwrap();

        cache.meta.sync_all().unwrap();
        cache.data.set_len(BLOCK * 2).unwrap();
        cache.data.sync_all().unwrap();

        drop(cache);

        let recovered = Cache::open(
            &f.cache, &f.replica, &|| true,
        ).unwrap();

        assert_eq!(recovered.used_blocks(), 1);
        assert_eq!(recovered.data.metadata().unwrap().len(), BLOCK);

        assert_eq!(
            recovered.meta.metadata().unwrap().len(),
            (HEADER + RECORD) as u64,
        );
    }

    #[test]
    fn manager_cache_rejects_changed_usb_source() {
        let f = fixture();

        let mut cache = Cache::open(
            &f.cache, &f.replica, &|| true,
        ).unwrap();

        let path = f.usb.join("ampr_zstd-000.pak");

        OpenOptions::new()
            .write(true).open(path).unwrap()
            .set_len(BLOCK + 18).unwrap();

        assert!(cache.append_with_room(
            &f.replica, 0, 0, 0, 64,
            Some(MIN_FREE), &|| true,
        ).is_err());

        assert_eq!(cache.used_blocks(), 0);
        assert_eq!(cache.data.metadata().unwrap().len(), 0);
    }

    #[test]
    fn manager_cache_rejects_unknown_space_and_duplicates() {
        let f = fixture();

        let mut cache = Cache::open(
            &f.cache, &f.replica, &|| true,
        ).unwrap();

        for room in [None, Some(MIN_FREE - 1), Some(u64::MAX)] {
            assert!(cache.append_with_room(
                &f.replica, 0, 0, 0, 64,
                room, &|| true,
            ).is_err());
        }

        append(&mut cache, &f, 0);

        assert!(cache.append_with_room(
            &f.replica, 0, 0, 1, 64,
            Some(MIN_FREE), &|| true,
        ).is_err());

        assert_eq!(cache.used_blocks(), 1);
        assert!(cache.inventory_page(0, 2, &mut [0; 32]).is_none());
    }

    #[test]
    fn manager_cache_foreign_archive_is_preserved() {
        let f = fixture();

        let mut cache = Cache::open(
            &f.cache, &f.replica, &|| true,
        ).unwrap();

        append(&mut cache, &f, 0);
        drop(cache);

        let path = f.cache.join("banana-ssd.map");
        let mut original = fs::read(&path).unwrap();

        original[8] ^= 0xff;
        fs::write(&path, &original).unwrap();

        assert!(Cache::open(&f.cache, &f.replica, &|| true).is_err());

        assert_eq!(fs::read(path).unwrap(), original);

        assert_eq!(
            fs::metadata(f.cache.join("banana-ssd.dat"))
                .unwrap().len(),
            BLOCK,
        );
    }

    #[test]
    fn manager_cache_crc32_standard_vector() {
        assert_eq!(crc32(b"123456789"), 0xcbf4_3926);
    }
}
