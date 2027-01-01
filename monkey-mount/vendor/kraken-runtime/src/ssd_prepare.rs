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
pub(crate) const MAX_BATCH_BLOCKS: usize = 64;
const HEADER: usize = 24;
const RECORD: usize = 16;
const MAX_SLOTS: u32 = 163_840;
const ROOT_BYTES: usize = 1024;
const RESERVE: u64 = 256 * 1024 * 1024;
#[cfg(test)]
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

// Same IEEE CRC32 as the runtime/map format, with one table lookup per byte.
const fn crc_table() -> [u32;256] {
    let mut table=[0u32;256];
    let mut i=0;
    while i<256 {
        let mut v=i as u32;
        let mut bit=0;
        while bit<8 {
            v=(v>>1) ^ (0xedb8_8320 & 0u32.wrapping_sub(v&1));
            bit+=1;
        }
        table[i]=v;
        i+=1;
    }
    table
}
const CRC_TABLE:[u32;256]=crc_table();
fn crc32(bytes: &[u8]) -> u32 {
    let mut crc=!0u32;
    for &byte in bytes {
        crc=(crc>>8) ^ CRC_TABLE[((crc^u32::from(byte))&255) as usize];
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

fn ssd_step<T>(step: &str, result: io::Result<T>) -> io::Result<T> {
    result.map_err(|e| io::Error::new(e.kind(), format!("{step}: {e}")))
}

fn lock_cache(app0: &Path) -> io::Result<File> {
    // flock coordinates access; the lock file itself is never written.
    // Open an existing lock read-only, preserving its owner and mode.
    let path = app0.join("banana-ssd.lock");
    let owner = ssd_step(
        "open banana-ssd.lock",
        match open_regular(&path, false) {
            Err(e) if e.kind() == io::ErrorKind::NotFound =>
                open_regular(&path, true),
            result => result,
        },
    )?;

    let result = unsafe {
        libc::flock(
            owner.as_raw_fd(),
            libc::LOCK_EX | libc::LOCK_NB,
        )
    };

    if result != 0 {
        return ssd_step("flock banana-ssd.lock", Err(io::Error::last_os_error()));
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

    pub(crate) fn decode(b: &[u8; RECORD]) -> Option<Self> {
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

    fn open_volume(&self, volume:u16, allowed:&dyn Fn()->bool)
        -> io::Result<(PathBuf,File,Stamp)> {
        check(allowed)?;
        directory(&self.root)?;
        let expected=*self.stamps.get(volume as usize)
            .ok_or_else(|| error("Volume outside verified replica"))?;
        let path=self.root.join(format!("ampr_zstd-{volume:03}.pak"));
        let source=open_regular(&path,false)?;
        if stamp(&source.metadata()?)!=expected || stamp(&fs::symlink_metadata(&path)?)!=expected {
            return Err(error("USB replica changed since verification"));
        }
        let mut header=[0u8;64];
        source.read_exact_at(&mut header,0)?;
        let expected_crc=word(&header,60);
        header[60..64].fill(0);
        if &header[..8]!=b"AMPRZDT1" || header[24..40]!=self.archive
            || word(&header,16)!=u32::from(volume)
            || word(&header,20)!=self.stamps.len() as u32 || crc32(&header)!=expected_crc {
            return Err(error("USB replica header mismatch"));
        }
        check(allowed)?;
        Ok((path,source,expected))
    }

    fn read_from_volume(&self, volume:u16, block:u32,
        opened:&(PathBuf,File,Stamp), allowed:&dyn Fn()->bool) -> io::Result<Vec<u8>> {
        check(allowed)?;
        directory(&self.root)?;
        let (path,source,expected)=opened;
        let len=self.length(volume,block).ok_or_else(||error("Block outside verified replica"))?;
        // Never allow descriptor reuse to weaken the named-file or generation checks.
        if stamp(&source.metadata()?)!=*expected || stamp(&fs::symlink_metadata(path)?)!=*expected {
            return Err(error("USB replica changed before read"));
        }
        let mut bytes=vec![0;len as usize];
        source.read_exact_at(&mut bytes,u64::from(block)*BLOCK)?;
        if stamp(&source.metadata()?)!=*expected || stamp(&fs::symlink_metadata(path)?)!=*expected {
            return Err(error("USB replica changed during read"));
        }
        check(allowed)?;
        Ok(bytes)
    }

    /// The server's order determines SSD slots. Sorting *only* the USB
    /// read order reduces seeks without altering the selected blocks/map.
    fn read_batch(&self,rows:&[(u16,u32)],sorted:bool,allowed:&dyn Fn()->bool)
        ->io::Result<Vec<Vec<u8>>> {
        if rows.is_empty() || rows.len()>MAX_BATCH_BLOCKS { return Err(error("Invalid SSD read batch")); }
        let mut order: Vec<usize> = (0..rows.len()).collect();
        if sorted { order.sort_unstable_by_key(|&i|rows[i]); }
        let mut buffers: Vec<Option<Vec<u8>>> = (0..rows.len()).map(|_|None).collect();
        let mut active: Option<(u16,(PathBuf,File,Stamp))> = None;
        for i in order {
            check(allowed)?;
            let (volume,block)=rows[i];
            if active.as_ref().is_none_or(|(v,_)|*v!=volume) {
                active=Some((volume,self.open_volume(volume,allowed)?));
            }
            let (_,opened)=active.as_ref().ok_or_else(||error("Missing verified USB descriptor"))?;
            buffers[i]=Some(self.read_from_volume(volume,block,opened,allowed)?);
        }
        buffers.into_iter().map(|b|b.ok_or_else(||error("Missing SSD batch data"))).collect()
    }

}

// One durable record describing a single physical relocation.
// No second cache file and no original game data are stored here.
const SHRINK_FILE: &str = "banana-ssd.shrink";
const SHRINK_TEMP: &str = "banana-ssd.shrink.tmp";
const SHRINK_BYTES: usize = 84;

#[derive(Clone, Debug)]
struct ShrinkJournal {
    archive: [u8; 16],
    base: u32,
    slot: u32,
    old_end: u64,
    new_end: u64,
    victim: Record,
    tail: Record,
}

impl ShrinkJournal {
    fn old_meta(&self) -> u64 {
        HEADER as u64 + u64::from(self.base) * RECORD as u64
    }

    fn new_meta(&self) -> u64 {
        self.old_meta() - RECORD as u64
    }

    fn encode(&self) -> [u8; SHRINK_BYTES] {
        let mut b = [0; SHRINK_BYTES];

        b[..8].copy_from_slice(b"BSSDR001");
        b[8..24].copy_from_slice(&self.archive);
        b[24..28].copy_from_slice(&self.base.to_le_bytes());
        b[28..32].copy_from_slice(&self.slot.to_le_bytes());
        b[32..40].copy_from_slice(&self.old_end.to_le_bytes());
        b[40..48].copy_from_slice(&self.new_end.to_le_bytes());
        b[48..64].copy_from_slice(&self.victim.encode());
        b[64..80].copy_from_slice(&self.tail.encode());

        let checksum = crc32(&b[..80]);

        b[80..84].copy_from_slice(&checksum.to_le_bytes());

        b
    }

    fn decode(b: &[u8; SHRINK_BYTES]) -> Option<Self> {
        if &b[..8] != b"BSSDR001"
            || crc32(&b[..80]) != word(b, 80)
        {
            return None;
        }

        let result = Self {
            archive: b[8..24].try_into().ok()?,
            base: word(b, 24),
            slot: word(b, 28),
            old_end: u64::from_le_bytes(
                b[32..40].try_into().ok()?
            ),
            new_end: u64::from_le_bytes(
                b[40..48].try_into().ok()?
            ),
            victim: Record::decode(
                b[48..64].try_into().ok()?
            )?,
            tail: Record::decode(
                b[64..80].try_into().ok()?
            )?,
        };

        if !(2..=MAX_SLOTS).contains(&result.base)
            || result.slot >= result.base - 1
            || (result.victim.volume, result.victim.block)
                == (result.tail.volume, result.tail.block)
        {
            return None;
        }

        let old_end = u64::from(result.base - 1) * BLOCK
            + u64::from(result.tail.length);

        let new_start = u64::from(result.base - 2) * BLOCK;

        if result.old_end != old_end
            || result.new_end <= new_start
            || result.new_end > new_start + BLOCK
            || (result.slot == result.base - 2
                && result.new_end != new_start
                    + u64::from(result.tail.length))
        {
            return None;
        }

        Some(result)
    }
}

fn read_shrink(app0: &Path) -> io::Result<Option<ShrinkJournal>> {
    let path = app0.join(SHRINK_FILE);

    match fs::symlink_metadata(&path) {
        Ok(_) => {}
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            return Ok(None);
        }
        Err(e) => return Err(e),
    }

    let file = open_regular(&path, false)?;

    if file.metadata()?.len() != SHRINK_BYTES as u64 {
        return Err(error("Invalid SSD shrink journal size"));
    }

    let mut bytes = [0; SHRINK_BYTES];

    file.read_exact_at(&mut bytes, 0)?;

    ShrinkJournal::decode(&bytes)
        .map(Some)
        .ok_or_else(|| error("Invalid SSD shrink journal checksum"))
}

fn publish_shrink(
    app0: &Path,
    journal: &ShrinkJournal,
    allowed: &dyn Fn() -> bool,
) -> io::Result<()> {
    check(allowed)?;

    if read_shrink(app0)?.is_some() {
        return Err(error("Previous SSD shrink must recover first"));
    }

    let dir = File::open(app0)?;

    // If directory durability is unsupported, stop before mutation.
    dir.sync_all()?;

    let temp = app0.join(SHRINK_TEMP);

    match fs::symlink_metadata(&temp) {
        Ok(m) => {
            if !m.is_file()
                || m.nlink() != 1
                || m.dev() != dir.metadata()?.dev()
            {
                return Err(error("Unsafe SSD shrink staging file"));
            }

            fs::remove_file(&temp)?;
            dir.sync_all()?;
        }

        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err(e),
    }

    let file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .mode(0o644)
        .open(&temp)?;

    file.write_all_at(&journal.encode(), 0)?;
    file.sync_all()?;
    drop(file);

    // Cancellation before the durable journal cannot modify cache data.
    check(allowed)?;

    fs::rename(&temp, app0.join(SHRINK_FILE))?;
    dir.sync_all()
}

fn disk_record(meta: &File, slot: u32) -> io::Result<Record> {
    let mut raw = [0; RECORD];

    meta.read_exact_at(
        &mut raw,
        HEADER as u64 + u64::from(slot) * RECORD as u64,
    )?;

    Record::decode(&raw)
        .ok_or_else(|| error("Invalid SSD map record"))
}

/// Inspect a durable relocation without changing either cache file.
fn inspect_shrink(
    meta: &File,
    data: &File,
    journal: &ShrinkJournal,
) -> io::Result<Vec<u8>> {
    let mut header = [0; HEADER];

    meta.read_exact_at(&mut header, 0)?;

    if &header[..8] != b"BSSD0001"
        || header[8..] != journal.archive
    {
        return Err(error("SSD shrink archive mismatch"));
    }

    let meta_len = meta.metadata()?.len();
    let data_len = data.metadata()?.len();

    if meta_len != journal.old_meta()
        && meta_len != journal.new_meta()
    {
        return Err(error("SSD shrink map extent mismatch"));
    }

    if data_len != journal.old_end
        && data_len != journal.new_end
    {
        return Err(error("SSD shrink data extent mismatch"));
    }

    if meta_len == journal.old_meta() {
        if data_len != journal.old_end
            || disk_record(meta, journal.base - 1)? != journal.tail
        {
            return Err(error("SSD shrink original tail mismatch"));
        }
    } else if disk_record(meta, journal.slot)? != journal.tail {
        return Err(error("SSD shrink relocated record mismatch"));
    }

    // Before truncation the original tail remains intact.
    // After truncation the relocated copy must already be durable.
    let slot = if data_len == journal.old_end {
        journal.base - 1
    } else {
        journal.slot
    };

    let mut payload = vec![0; journal.tail.length as usize];

    data.read_exact_at(
        &mut payload, u64::from(slot) * BLOCK,
    )?;

    if crc32(&payload) != journal.tail.crc {
        return Err(error("SSD retained block checksum mismatch"));
    }

    Ok(payload)
}

/// Complete a previously authorized single-block transaction.
/// Once publication begins, finish this operation even if the caller's
/// permission is subsequently cancelled. Never start another operation.
fn finish_shrink(
    app0: &Path,
    meta: &File,
    data: &File,
    journal: &ShrinkJournal,
    payload: &[u8],
) -> io::Result<()> {
    if payload.len() != journal.tail.length as usize
        || crc32(payload) != journal.tail.crc
    {
        return Err(error("Invalid SSD relocation payload"));
    }

    if data.metadata()?.len() == journal.old_end {
        let offset = u64::from(journal.slot) * BLOCK;

        data.write_all_at(payload, offset)?;
        data.sync_all()?;

        let mut verified = vec![0; payload.len()];

        data.read_exact_at(&mut verified, offset)?;

        if verified != payload
            || crc32(&verified) != journal.tail.crc
        {
            return Err(error("SSD relocation readback mismatch"));
        }

        meta.write_all_at(
            &journal.tail.encode(),
            HEADER as u64
                + u64::from(journal.slot) * RECORD as u64,
        )?;

        meta.sync_all()?;

        // Remove the obsolete last entry before shortening data.
        resize_synced(meta, journal.new_meta())?;
        resize_synced(data, journal.new_end)?;
    } else if data.metadata()?.len() != journal.new_end
        || meta.metadata()?.len() != journal.new_meta()
    {
        return Err(error("Incomplete SSD shrink geometry"));
    }

    // If truncation already happened, do not rewrite the only
    // remaining copy of the retained block.
    fs::remove_file(app0.join(SHRINK_FILE))?;

    File::open(app0)?.sync_all()
}

/// Recovery is performed under the same exclusive cache lock,
/// before normal BSSD0001 prefix validation may truncate files.
fn recover_shrink(
    app0: &Path,
    meta: &File,
    data: &File,
    source: &VerifiedReplica,
    journal: &ShrinkJournal,
    allowed: &dyn Fn() -> bool,
) -> io::Result<()> {
    check(allowed)?;

    if journal.archive != source.archive
        || source.length(
            journal.victim.volume, journal.victim.block,
        ) != Some(journal.victim.length)
        || source.length(
            journal.tail.volume, journal.tail.block,
        ) != Some(journal.tail.length)
    {
        return Err(error("SSD shrink source identity mismatch"));
    }

    let payload = inspect_shrink(meta, data, journal)?;

    let mut keys = BTreeSet::new();
    let mut end = 0u64;

    // Verify every surviving record. The victim slot can contain
    // an interrupted metadata write; its replacement is journaled.
    for slot in 0..journal.base - 1 {
        check(allowed)?;

        let record = if slot == journal.slot {
            journal.tail
        } else {
            disk_record(meta, slot)?
        };

        if source.length(record.volume, record.block)
            != Some(record.length)
            || !keys.insert((record.volume, record.block))
        {
            return Err(error("Invalid surviving SSD record"));
        }

        end = u64::from(slot) * BLOCK
            + u64::from(record.length);
    }

    if end != journal.new_end {
        return Err(error("SSD shrink surviving extent mismatch"));
    }

    check(allowed)?;

    finish_shrink(app0, meta, data, journal, &payload)
}

/// Provision only an empty BSSD0001 pair. The staged archive identity
/// comes from Manager's verified source, never from an existing SSD map.
/// No source bytes are copied, no journal is recovered, and no existing
/// records are removed here. All physical copying still requires CONTROL.
pub(crate) fn initialize_empty(
    app0: &Path,
    archive: [u8; 16],
    allowed: &dyn Fn() -> bool,
) -> io::Result<bool> {
    check(allowed)?;
    ssd_step("validate cache directory", directory(app0))?;
    let owner = lock_cache(app0)?;
    check(allowed)?;

    if ssd_step("read shrink journal", read_shrink(app0))?.is_some() {
        return Err(error("SSD shrink recovery required before initialization"));
    }

    let dir = ssd_step("open cache directory", File::open(app0))?;
    let dev = owner.metadata()?.dev();
    if dir.metadata()?.dev() != dev {
        return Err(error("SSD lock is on another filesystem"));
    }

    let existing = |name: &str| -> io::Result<Option<File>> {
        match open_regular(&app0.join(name), false) {
            Ok(file) if file.metadata()?.dev() == dev => Ok(Some(file)),
            Ok(_) => Err(error("SSD files are on different filesystems")),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e),
        }
    };
    let meta = ssd_step("inspect SSD map", existing("banana-ssd.map"))?;
    let data = ssd_step("inspect SSD data", existing("banana-ssd.dat"))?;
    let meta_len = meta.as_ref().map(|f| f.metadata().map(|m| m.len())).transpose()?;
    let data_len = data.as_ref().map(|f| f.metadata().map(|m| m.len())).transpose()?;

    let mut want = [0u8; HEADER];
    want[..8].copy_from_slice(b"BSSD0001");
    want[8..].copy_from_slice(&archive);

    if meta_len.unwrap_or(0) != 0 || data_len.unwrap_or(0) != 0 {
        // Leave every existing nonempty pair untouched, including a foreign,
        // truncated or otherwise invalid pair. Only the offline recovery
        // path may inspect/repair its records with the verified USB source.
        let (Some(meta), Some(_data)) = (meta.as_ref(), data.as_ref()) else {
            return Err(error("Incomplete existing SSD cache pair"));
        };
        if meta_len.unwrap_or(0) < HEADER as u64 {
            return Err(error("Incomplete SSD archive identity"));
        }
        let mut actual = [0u8; HEADER];
        meta.read_exact_at(&mut actual, 0)?;
        if actual != want {
            return Err(error("SSD cache belongs to another archive"));
        }
        return Ok(false);
    }

    // Only missing / zero-length files are eligible. This also handles a
    // crash between creating the two empty files, without guessing at any
    // previously published data. The stable owner lock covers both files.
    drop(meta);
    drop(data);
    check(allowed)?;
    ssd_step("directory sync before creation", dir.sync_all())?;
    let data = ssd_step("create SSD data", open_regular(&app0.join("banana-ssd.dat"), true))?;
    let meta = ssd_step("create SSD map", open_regular(&app0.join("banana-ssd.map"), true))?;
    if data.metadata()?.dev() != dev || meta.metadata()?.dev() != dev
        || data.metadata()?.len() != 0 || meta.metadata()?.len() != 0
    {
        return Err(error("SSD cache changed during initialization"));
    }

    // Publish the empty data file before the archive header. The next
    // writer may append only after normal inventory and lease checks.
    ssd_step("sync SSD data", data.sync_all())?;
    ssd_step("directory sync after data sync", dir.sync_all())?;
    check(allowed)?;
    ssd_step("write SSD header", meta.write_all_at(&want, 0))?;
    ssd_step("sync SSD map", meta.sync_all())?;
    ssd_step("directory sync after map sync", dir.sync_all())?;
    Ok(true)
}

pub(crate) struct Cache {
    app0: PathBuf,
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

        let pending = read_shrink(app0)?;

        if pending.is_some() {
            // Never manufacture missing files during recovery.
            fs::symlink_metadata(app0.join("banana-ssd.map"))?;
            fs::symlink_metadata(app0.join("banana-ssd.dat"))?;
        }

        let meta = open_regular(&app0.join("banana-ssd.map"), true)?;
        let data = open_regular(&app0.join("banana-ssd.dat"), true)?;

        let dev = owner.metadata()?.dev();

        if meta.metadata()?.dev() != dev
            || data.metadata()?.dev() != dev
        {
            return Err(error("SSD files are on different filesystems"));
        }

        if let Some(journal) = pending {
            recover_shrink(
                app0, &meta, &data, source, &journal, allowed,
            )?;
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
            app0: app0.to_path_buf(),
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
        if self.poisoned
            || total > self.used_blocks()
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

    fn make_shrink_journal(
        &self,
        slot: u32,
    ) -> io::Result<ShrinkJournal> {
        let base = self.used_blocks();

        if base < 2 || slot >= base - 1 {
            return Err(error("Invalid SSD relocation slot"));
        }

        let victim = self.records[slot as usize];
        let tail = self.records[(base - 1) as usize];

        let new_last = if slot == base - 2 {
            tail
        } else {
            self.records[(base - 2) as usize]
        };

        let result = ShrinkJournal {
            archive: self.archive,
            base,
            slot,
            old_end: u64::from(base - 1) * BLOCK
                + u64::from(tail.length),
            new_end: u64::from(base - 2) * BLOCK
                + u64::from(new_last.length),
            victim,
            tail,
        };

        ShrinkJournal::decode(&result.encode())
            .ok_or_else(|| error("Invalid SSD shrink geometry"))
    }

    /// Physical primitive only. The caller must possess a fresh,
    /// title-specific server eviction reservation.
    ///
    /// The offline CONTROL client verifies the exact grant first.
    pub(crate) fn evict_one(
        &mut self,
        expected_base: u32,
        slot: u32,
        expected: Record,
        allowed: &dyn Fn() -> bool,
    ) -> io::Result<()> {
        check(allowed)?;

        if self.poisoned
            || self.free_bytes().is_none()
            || expected_base != self.used_blocks()
            || self.records.get(slot as usize).copied()
                != Some(expected)
            || read_shrink(&self.app0)?.is_some()
        {
            return Err(error("SSD eviction base mismatch"));
        }

        if disk_record(&self.meta, slot)? != expected {
            return Err(error("SSD physical victim record mismatch"));
        }

        let base = self.used_blocks();

        if slot == base - 1 {
            // Tail-only removal needs no relocation journal and
            // therefore works without allocating a second block.
            let new_end = if base == 1 {
                0
            } else {
                u64::from(base - 2) * BLOCK
                    + u64::from(
                        self.records[(base - 2) as usize].length
                    )
            };

            check(allowed)?;
            self.poisoned = true;

            resize_synced(
                &self.meta,
                HEADER as u64
                    + u64::from(base - 1) * RECORD as u64,
            )?;

            resize_synced(&self.data, new_end)?;
        } else {
            let journal = self.make_shrink_journal(slot)?;

            let payload = inspect_shrink(
                &self.meta, &self.data, &journal,
            )?;

            check(allowed)?;

            self.poisoned = true;

            publish_shrink(
                &self.app0, &journal, allowed,
            )?;

            finish_shrink(
                &self.app0,
                &self.meta,
                &self.data,
                &journal,
                &payload,
            )?;
        }

        // Match the physical slot replacement exactly.
        self.records.swap_remove(slot as usize);
        self.keys.remove(&(expected.volume, expected.block));
        self.poisoned = false;

        Ok(())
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
        let records=self.append_batch_with_room(source,&[(volume,block)],slot,target_mib,room,false,allowed)?;
        records.into_iter().next().ok_or_else(||error("Missing SSD append record"))
    }

    pub(crate) fn append_batch(&mut self,source:&VerifiedReplica,rows:&[(u16,u32)],
        slot:u32,target_mib:u32,sorted:bool,allowed:&dyn Fn()->bool)->io::Result<Vec<Record>> {
        let room=self.free_bytes();
        self.append_batch_with_room(source,rows,slot,target_mib,room,sorted,allowed)
    }

    fn append_batch_with_room(&mut self,source:&VerifiedReplica,rows:&[(u16,u32)],
        slot:u32,target_mib:u32,room:Option<u64>,sorted:bool,
        allowed:&dyn Fn()->bool)->io::Result<Vec<Record>> {
        check(allowed)?;
        if rows.is_empty() || rows.len()>MAX_BATCH_BLOCKS { return Err(error("Invalid SSD batch size")); }
        let end_slot=slot.checked_add(rows.len() as u32).ok_or_else(||error("SSD slot overflow"))?;
        let required=RESERVE+(rows.len() as u64)*(BLOCK+RECORD as u64);
        if self.poisoned || self.archive!=source.archive
            || self.sizes.len()!=source.stamps.len()
            || self.sizes.iter().zip(&source.stamps).any(|(a,b)|*a!=b[0])
            || slot!=self.used_blocks() || target_mib==0 || target_mib>MAX_SLOTS/4
            || end_slot>target_mib*4 || end_slot>MAX_SLOTS
            || room.is_none_or(|n|n<required || n==u64::MAX) {
            return Err(error("SSD batch append not permitted"));
        }
        let mut seen=BTreeSet::new();
        for &(volume,block) in rows {
            if source.length(volume,block).is_none() || self.keys.contains(&(volume,block))
                || !seen.insert((volume,block)) {
                return Err(error("Duplicate or invalid SSD batch block"));
            }
        }

        // All read buffers are bounded by MAX_BATCH_BLOCKS*256KiB (16 MiB).
        // Read order can differ from publication order, but slot identity cannot.
        let buffers=source.read_batch(rows,sorted,allowed)?;
        let mut records=Vec::with_capacity(rows.len());
        let mut encoded=Vec::with_capacity(rows.len()*RECORD);
        for (&(volume,block),bytes) in rows.iter().zip(&buffers) {
            check(allowed)?;
            let r=Record {volume,block,length:bytes.len() as u32,crc:crc32(bytes)};
            encoded.extend_from_slice(&r.encode());
            records.push(r);
        }
        check(allowed)?;

        // Preserve the exact old prefix, including a short final block.
        let previous_end=self.records.last().map_or(0,|last|
            u64::from(slot-1)*BLOCK+u64::from(last.length));
        let meta_at=HEADER as u64+u64::from(slot)*RECORD as u64;
        self.poisoned=true;
        let written=(||->io::Result<()> {
            for (i,bytes) in buffers.iter().enumerate() {
                check(allowed)?;
                self.data.write_all_at(bytes,u64::from(slot+i as u32)*BLOCK)?;
            }
            // One durable data barrier for the whole batch. No map entry
            // can reference a block before the data has been synced and verified.
            self.data.sync_all()?;
            check(allowed)?;
            let mut verified=vec![0;BLOCK as usize];
            for (i,bytes) in buffers.iter().enumerate() {
                check(allowed)?;
                self.data.read_exact_at(&mut verified[..bytes.len()],u64::from(slot+i as u32)*BLOCK)?;
                if verified[..bytes.len()]!=bytes[..] { return Err(error("SSD physical readback mismatch")); }
            }
            check(allowed)
        })();
        if let Err(e)=written {
            if let Err(rollback)=resize_synced(&self.data,previous_end) {
                return Err(io::Error::new(rollback.kind(),format!("{e}; unpublished SSD batch rollback failed: {rollback}")));
            }
            return Err(e);
        }

        // Publication boundary: once metadata writes start, finish the durable
        // barrier even if cancellation arrives. A crash may leave a valid
        // complete prefix of the already-synced data; existing recovery trims
        // any incomplete map record and the unreferenced physical tail.
        if let Err(e)=self.meta.write_all_at(&encoded,meta_at).and_then(|_|self.meta.sync_all()) {
            if resize_synced(&self.meta,meta_at).is_ok() {
                let _=resize_synced(&self.data,previous_end);
            }
            return Err(e);
        }
        self.records.extend(records.iter().copied());
        self.keys.extend(rows.iter().copied());
        self.poisoned=false;
        Ok(records)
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
    fn mount_initializes_empty_map_without_usb_and_preserves_existing() {
        let f = fixture();
        fs::remove_dir_all(&f.usb).unwrap();
        let archive = f.replica.archive;
        assert!(initialize_empty(&f.cache, archive, &|| true).unwrap());
        let mut expected = b"BSSD0001".to_vec();
        expected.extend(archive);
        assert_eq!(fs::read(f.cache.join("banana-ssd.map")).unwrap(), expected);
        assert_eq!(fs::metadata(f.cache.join("banana-ssd.dat")).unwrap().len(), 0);
        assert!(!initialize_empty(&f.cache, archive, &|| true).unwrap());
        assert!(initialize_empty(&f.cache, [0x22;16], &|| true).is_err());
        assert_eq!(fs::read(f.cache.join("banana-ssd.map")).unwrap(), expected);
        assert_eq!(fs::metadata(f.cache.join("banana-ssd.dat")).unwrap().len(), 0);
    }

    #[test]
    fn mount_does_not_replace_nonempty_or_incomplete_ssd_data() {
        let f = fixture();
        let path = f.cache.join("banana-ssd.dat");
        fs::write(&path, b"preserve").unwrap();
        assert!(initialize_empty(&f.cache, f.replica.archive, &|| true).is_err());
        assert_eq!(fs::read(path).unwrap(), b"preserve");
        assert!(!f.cache.join("banana-ssd.map").exists());
    }

    #[test]
    fn mount_respects_owner_lock_cancellation_and_pending_journal() {
        let f = fixture();
        assert!(initialize_empty(&f.cache, f.replica.archive, &|| false).is_err());
        assert!(!f.cache.join("banana-ssd.map").exists());
        let owner = lock_cache(&f.cache).unwrap();
        assert!(initialize_empty(&f.cache, f.replica.archive, &|| true).is_err());
        drop(owner);
        fs::write(f.cache.join(SHRINK_FILE), b"pending").unwrap();
        assert!(initialize_empty(&f.cache, f.replica.archive, &|| true).is_err());
        assert!(!f.cache.join("banana-ssd.map").exists());
        assert!(!f.cache.join("banana-ssd.dat").exists());
    }

    #[test]
    fn manager_shrink_relocates_verified_tail() {
        let f = fixture();

        let mut cache = Cache::open(
            &f.cache, &f.replica, &|| true,
        ).unwrap();

        let first = append(&mut cache, &f, 0);
        let last = append(&mut cache, &f, 1);

        cache.evict_one(2, 0, first, &|| true).unwrap();

        assert_eq!(cache.used_blocks(), 1);
        assert_eq!(cache.records, vec![last]);
        assert_eq!(cache.data.metadata().unwrap().len(), 17);
        assert_eq!(
            cache.meta.metadata().unwrap().len(),
            (HEADER + RECORD) as u64,
        );

        assert!(!f.cache.join(SHRINK_FILE).exists());

        drop(cache);

        let cache = Cache::open(
            &f.cache, &f.replica, &|| true,
        ).unwrap();

        assert_eq!(cache.records, vec![last]);

        let mut bytes = [0; 17];

        cache.data.read_exact_at(&mut bytes, 0).unwrap();
        assert_eq!(crc32(&bytes), last.crc);
        assert_eq!(bytes, [0x5a; 17]);
    }

    #[test]
    fn manager_shrink_tail_and_empty_map_are_safe() {
        let f = fixture();

        let mut cache = Cache::open(
            &f.cache, &f.replica, &|| true,
        ).unwrap();

        let first = append(&mut cache, &f, 0);
        let last = append(&mut cache, &f, 1);

        assert!(
            cache.evict_one(3, 1, last, &|| true).is_err()
        );

        assert!(
            cache.evict_one(2, 1, first, &|| true).is_err()
        );

        assert!(
            cache.evict_one(2, 1, last, &|| false).is_err()
        );

        assert_eq!(cache.used_blocks(), 2);

        cache.evict_one(2, 1, last, &|| true).unwrap();

        assert_eq!(
            cache.data.metadata().unwrap().len(), BLOCK
        );

        cache.evict_one(1, 0, first, &|| true).unwrap();

        assert_eq!(cache.used_blocks(), 0);
        assert_eq!(cache.data.metadata().unwrap().len(), 0);
        assert_eq!(
            cache.meta.metadata().unwrap().len(),
            HEADER as u64,
        );

        drop(cache);

        let cache = Cache::open(
            &f.cache, &f.replica, &|| true,
        ).unwrap();

        assert_eq!(cache.used_blocks(), 0);
    }

    #[test]
    fn manager_shrink_recovers_each_publication_boundary() {
        for phase in 0..5 {
            let f = fixture();

            let mut cache = Cache::open(
                &f.cache, &f.replica, &|| true,
            ).unwrap();

            append(&mut cache, &f, 0);
            let tail = append(&mut cache, &f, 1);

            let journal = cache.make_shrink_journal(0).unwrap();

            let payload = inspect_shrink(
                &cache.meta, &cache.data, &journal,
            ).unwrap();

            publish_shrink(
                &f.cache, &journal, &|| true,
            ).unwrap();

            if phase == 1 {
                // Interrupted destination write.
                cache.data.write_all_at(&payload[..4], 0).unwrap();
                cache.data.sync_all().unwrap();
            }

            if phase >= 2 {
                cache.data.write_all_at(&payload, 0).unwrap();
                cache.data.sync_all().unwrap();

                // Interrupted metadata record.
                cache.meta.write_all_at(
                    &[0xaa; 5], HEADER as u64,
                ).unwrap();

                cache.meta.sync_all().unwrap();
            }

            if phase >= 3 {
                cache.meta.write_all_at(
                    &tail.encode(), HEADER as u64,
                ).unwrap();

                cache.meta.sync_all().unwrap();

                resize_synced(
                    &cache.meta, journal.new_meta(),
                ).unwrap();
            }

            if phase >= 4 {
                resize_synced(
                    &cache.data, journal.new_end,
                ).unwrap();
            }

            drop(cache);

            let recovered = Cache::open(
                &f.cache, &f.replica, &|| true,
            ).unwrap();

            assert_eq!(recovered.records, vec![tail]);
            assert_eq!(
                recovered.data.metadata().unwrap().len(), 17
            );

            assert!(!f.cache.join(SHRINK_FILE).exists());

            let mut data = [0; 17];

            recovered.data.read_exact_at(&mut data, 0).unwrap();

            assert_eq!(crc32(&data), tail.crc);
        }
    }

    #[test]
    fn manager_shrink_refuses_corrupt_retained_payload() {
        let f = fixture();

        let mut cache = Cache::open(
            &f.cache, &f.replica, &|| true,
        ).unwrap();

        let first = append(&mut cache, &f, 0);
        append(&mut cache, &f, 1);

        cache.data.write_all_at(b"bad", BLOCK).unwrap();
        cache.data.sync_all().unwrap();

        let before = fs::read(
            f.cache.join("banana-ssd.map")
        ).unwrap();

        assert!(
            cache.evict_one(2, 0, first, &|| true).is_err()
        );

        assert_eq!(cache.used_blocks(), 2);
        assert!(!f.cache.join(SHRINK_FILE).exists());

        assert_eq!(
            fs::read(f.cache.join("banana-ssd.map")).unwrap(),
            before,
        );
    }

    #[test]
    fn manager_shrink_invalid_journal_preserves_cache_files() {
        let f = fixture();

        let mut cache = Cache::open(
            &f.cache, &f.replica, &|| true,
        ).unwrap();

        append(&mut cache, &f, 0);
        append(&mut cache, &f, 1);

        let journal = cache.make_shrink_journal(0).unwrap();

        let mut bytes = journal.encode();
        bytes[30] ^= 1;

        fs::write(f.cache.join(SHRINK_FILE), bytes).unwrap();

        let meta = fs::read(
            f.cache.join("banana-ssd.map")
        ).unwrap();

        let data = fs::read(
            f.cache.join("banana-ssd.dat")
        ).unwrap();

        drop(cache);

        assert!(
            Cache::open(
                &f.cache, &f.replica, &|| true,
            ).is_err()
        );

        assert_eq!(
            fs::read(f.cache.join("banana-ssd.map")).unwrap(),
            meta,
        );

        assert_eq!(
            fs::read(f.cache.join("banana-ssd.dat")).unwrap(),
            data,
        );

        assert!(f.cache.join(SHRINK_FILE).exists());
    }

    #[test]
    fn existing_read_only_lock_preserves_exclusion_and_identity() {
        use std::os::unix::fs::PermissionsExt;

        let f = fixture();
        let path = f.cache.join("banana-ssd.lock");
        File::create(&path).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o444)).unwrap();
        let before = fs::metadata(&path).unwrap();

        let owner = lock_cache(&f.cache).unwrap();
        let flags = unsafe { libc::fcntl(owner.as_raw_fd(), libc::F_GETFL) };
        assert!(flags >= 0);
        assert_eq!(flags & libc::O_ACCMODE, libc::O_RDONLY);
        assert!(lock_cache(&f.cache).is_err());
        drop(owner);

        let next = lock_cache(&f.cache).unwrap();
        let after = next.metadata().unwrap();
        assert_eq!((after.dev(), after.ino()), (before.dev(), before.ino()));
        assert_eq!(after.mode(), before.mode());
        assert_eq!((after.uid(), after.gid()), (before.uid(), before.gid()));
        assert_eq!(after.len(), before.len());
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
    fn fast_crc_preserves_standard_and_existing_format() {
        assert_eq!(crc32(b"123456789"),0xcbf43926);
        assert_eq!(crc32(b""),0);
    }

    #[test]
    fn sorted_batch_preserves_server_slot_order_and_recovers() {
        let f=fixture();
        let mut cache=Cache::open(&f.cache,&f.replica,&||true).unwrap();
        let room=RESERVE+2*(BLOCK+RECORD as u64);
        let rows=[(0,1),(0,0)];
        let r=cache.append_batch_with_room(&f.replica,&rows,0,64,Some(room),true,&||true).unwrap();
        assert_eq!(r.iter().map(|r|r.block).collect::<Vec<_>>(),vec![1,0]);
        assert_eq!(cache.used_blocks(),2);
        let data=fs::read(f.cache.join("banana-ssd.dat")).unwrap();
        let original=fs::read(f.usb.join("ampr_zstd-000.pak")).unwrap();
        assert_eq!(&data[..17],&original[BLOCK as usize..]);
        assert_eq!(&data[BLOCK as usize..],&original[..BLOCK as usize]);
        assert_eq!(data.len(),2*BLOCK as usize);
        drop(cache);
        let cache=Cache::open(&f.cache,&f.replica,&||true).unwrap();
        assert_eq!(cache.records,r);
    }

    #[test]
    fn interrupted_batch_map_recovers_only_complete_prefix() {
        let f = fixture();
        let mut cache = Cache::open(&f.cache, &f.replica, &|| true).unwrap();
        let room = RESERVE + 2 * (BLOCK + RECORD as u64);
        let records = cache.append_batch_with_room(&f.replica, &[(0, 0), (0, 1)],
            0, 64, Some(room), true, &|| true).unwrap();
        // Simulate interruption during the metadata write after durable data:
        // a complete first map record and torn second record.
        resize_synced(&cache.meta, (HEADER + RECORD + RECORD / 2) as u64).unwrap();
        drop(cache);
        let cache = Cache::open(&f.cache, &f.replica, &|| true).unwrap();
        assert_eq!(cache.records, vec![records[0]]);
        assert_eq!(cache.meta.metadata().unwrap().len(), (HEADER + RECORD) as u64);
        assert_eq!(cache.data.metadata().unwrap().len(), BLOCK);
    }

    #[test]
    fn batch_rejects_duplicate_and_insufficient_room_before_writing() {
        let f=fixture();
        let mut cache=Cache::open(&f.cache,&f.replica,&||true).unwrap();
        let room=RESERVE+2*(BLOCK+RECORD as u64);
        assert!(cache.append_batch_with_room(&f.replica,&[(0,0),(0,0)],0,64,Some(room),true,&||true).is_err());
        assert!(cache.append_batch_with_room(&f.replica,&[(0,0),(0,1)],0,64,Some(room-1),true,&||true).is_err());
        assert_eq!(cache.used_blocks(),0);
        assert_eq!(cache.data.metadata().unwrap().len(),0);
        assert_eq!(cache.meta.metadata().unwrap().len(),HEADER as u64);
    }

    #[test]
    fn cancelled_batch_is_not_partially_published() {
        let f=fixture();
        let mut cache=Cache::open(&f.cache,&f.replica,&||true).unwrap();
        let data=f.cache.join("banana-ssd.dat");
        let allowed=||fs::metadata(&data).unwrap().len()==0;
        let room=RESERVE+2*(BLOCK+RECORD as u64);
        assert!(cache.append_batch_with_room(&f.replica,&[(0,0),(0,1)],0,64,Some(room),true,&allowed).is_err());
        assert_eq!(cache.used_blocks(),0);
        assert_eq!(cache.meta.metadata().unwrap().len(),HEADER as u64);
        assert_eq!(cache.data.metadata().unwrap().len(),0);
        drop(cache);
        let cache=Cache::open(&f.cache,&f.replica,&||true).unwrap();
        assert_eq!(cache.used_blocks(),0);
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

        // A graceful cancellation cleans the unpublished tail before
        // surrendering ownership, not on some later preparation.
        assert_eq!(fs::metadata(&data).unwrap().len(), 0);

        drop(cache);

        let recovered = Cache::open(
            &f.cache, &f.replica, &|| true,
        ).unwrap();

        assert_eq!(recovered.used_blocks(), 0);
        assert_eq!(fs::metadata(data).unwrap().len(), 0);
    }

    #[test]
    fn cancelled_append_keeps_published_prefix_and_exact_length() {
        let f = fixture();
        let mut cache = Cache::open(&f.cache, &f.replica, &|| true).unwrap();
        let first = append(&mut cache, &f, 0);
        let data = f.cache.join("banana-ssd.dat");
        let before = fs::read(&data).unwrap();
        let allowed = || fs::metadata(&data).unwrap().len() == BLOCK;
        assert!(cache.append_with_room(
            &f.replica, 0, 1, 1, 64, Some(MIN_FREE), &allowed,
        ).is_err());
        assert_eq!(cache.records, vec![first]);
        assert_eq!(fs::read(&data).unwrap(), before);
        assert_eq!(cache.meta.metadata().unwrap().len(), (HEADER + RECORD) as u64);
        drop(cache);
        let cache = Cache::open(&f.cache, &f.replica, &|| true).unwrap();
        assert_eq!(cache.records, vec![first]);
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
