// SPDX-License-Identifier: GPL-3.0-or-later
//! Persistent, title-specific block observations.
//! No DATA dispatch, no SSD builder commands and no record eviction.

use crate::catalogue::{Catalogue, open_row, verify_row};
use crate::config::{TelemetryMode, valid_rel};
use crate::learning_blocks::{BLOCK_BYTES, MAX_BLOCKS_PER_EVENT};
use crate::learning_session::SessionKey;
use crate::ssd_planner::{
    Block, HistoricalEvidence, ProfileHistory, MAX_HISTORY_ROWS, MIN_HITS,
};
use crate::telemetry_decode::{Batch, Source};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const HEADER_BYTES: usize = 128;
const MAX_INDEX_BYTES: u64 = 64 * 1024 * 1024;
const MAX_PARAM_BYTES: u64 = 1024 * 1024;
const MAX_VOLUMES: u32 = 4096;

const SHARD_BLOCKS: u32 = 256;
const COUNTERS: usize = 12;
const RECORD_BYTES: usize = 4 + COUNTERS * 8;
const SHARD_LIMIT: usize = 8 + SHARD_BLOCKS as usize * RECORD_BYTES + 32;
const SHARD_MAGIC: &[u8; 8] = b"MPLRN001";

const MAX_PENDING: usize = 32768;
const FLUSH_THRESHOLD: usize = 8192;
const FLUSH_TIME: Duration = Duration::from_secs(5);
const IDENTITY_TTL: Duration = Duration::from_secs(60);
const MAX_IDENTITIES: usize = 8;

type Counters = [u64; COUNTERS];
type Rows = BTreeMap<u32, Counters>;

fn invalid(detail: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, detail)
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn le32(b: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(b[at..at + 4].try_into().unwrap())
}

fn le64(b: &[u8], at: usize) -> u64 {
    u64::from_le_bytes(b[at..at + 8].try_into().unwrap())
}

fn crc32(bytes: &[u8]) -> u32 {
    let mut crc = !0u32;

    for &byte in bytes {
        crc ^= u32::from(byte);

        for _ in 0..8 {
            let mask = 0u32.wrapping_sub(crc & 1);
            crc = (crc >> 1) ^ (0xedb88320 & mask);
        }
    }

    !crc
}

fn valid_title(title: &str) -> bool {
    let b = title.as_bytes();

    b.len() == 9
        && b[..4].iter().all(u8::is_ascii_uppercase)
        && b[4..].iter().all(u8::is_ascii_digit)
        && !title.starts_with("NPXS")
}

fn join(root: &str, file: &str) -> String {
    if root.is_empty() {
        file.to_owned()
    } else {
        format!("{root}/{file}")
    }
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
struct ProfileId {
    schema: u32,
    title_id: String,
    archive: String,
    revision: String,
    content_version: Option<String>,
}

impl ProfileId {
    fn directory(&self, base: &Path) -> PathBuf {
        base.join(&self.title_id)
            .join(&self.archive)
            .join(&self.revision)
    }
}

#[derive(Clone)]
struct Resolved {
    id: ProfileId,
    volumes: BTreeMap<Vec<u8>, (u32, u64)>,
}

fn resolve(catalogue: &Catalogue, batch: &Batch) -> io::Result<Resolved> {
    resolve_identity(catalogue, &batch.root, &batch.archive)
}

fn resolve_identity(
    catalogue: &Catalogue,
    root: &[u8],
    archive: &[u8; 16],
) -> io::Result<Resolved> {
    let root = std::str::from_utf8(root)
        .map_err(|_| invalid("Invalid telemetry root encoding"))?;

    if !root.is_empty() && !valid_rel(root) {
        return Err(invalid("Invalid telemetry root"));
    }

    let param_row = catalogue
        .lookup(&join(root, "sce_sys/param.json"))
        .ok_or_else(|| invalid("Title metadata not in catalogue"))?;

    let index_row = catalogue
        .lookup(&join(root, "ampr_zstd.index"))
        .ok_or_else(|| invalid("ZSTD index not in catalogue"))?;

    if param_row.root != index_row.root
        || param_row.size == 0
        || param_row.size > MAX_PARAM_BYTES
        || !(128..=MAX_INDEX_BYTES).contains(&index_row.size)
    {
        return Err(invalid("Invalid title metadata or index size"));
    }

    let mut param_file = open_row(param_row)?;
    let mut param = Vec::new();

    (&mut param_file)
        .take(MAX_PARAM_BYTES + 1)
        .read_to_end(&mut param)?;

    verify_row(param_row, &param_file)?;

    if param.len() as u64 != param_row.size {
        return Err(invalid("Title metadata changed"));
    }

    let value: serde_json::Value =
        serde_json::from_slice(&param).map_err(io::Error::other)?;

    let primary = value["titleId"].as_str();
    let alternate = value["title_id"].as_str();

    if primary.zip(alternate).is_some_and(|(a, b)| a != b) {
        return Err(invalid("Conflicting Title IDs"));
    }

    let title = primary
        .or(alternate)
        .filter(|s| valid_title(s))
        .ok_or_else(|| invalid("Missing or invalid Title ID"))?;

    let content_version = value["contentVersion"]
        .as_str()
        .filter(|s| !s.is_empty())
        .map(str::to_owned);

    if content_version.as_ref().is_some_and(|s| s.len() > 128) {
        return Err(invalid("Invalid content version"));
    }

    let mut index = open_row(index_row)?;

    let mut head = [0u8; HEADER_BYTES];
    index.read_exact(&mut head)?;

    if &head[..8] != b"AMPRZPK1"
        || le32(&head, 8) != 1
        || le32(&head, 12) != HEADER_BYTES as u32
        || head[16] != 18
        || !(1..=22).contains(&head[17])
        || head[18..20] != [0; 2]
        || le64(&head, 104) != 0
        || le64(&head, 120) != 0
        || head[24..40] != *archive
    {
        return Err(invalid("ZSTD archive identity mismatch"));
    }

    let expected_crc = le32(&head, 116);
    let mut checked = head;
    checked[112..120].fill(0);

    if crc32(&checked) != expected_crc {
        return Err(invalid("ZSTD index header CRC mismatch"));
    }

    let count = le32(&head, 20);
    let files = le64(&head, 40);
    let chunks = le64(&head, 48);

    let fo = le64(&head, 56);
    let co = le64(&head, 64);
    let vo = le64(&head, 72);
    let so = le64(&head, 80);
    let sl = le64(&head, 88);

    if count == 0
        || count > MAX_VOLUMES
        || files == 0
        || chunks == 0
        || chunks > u64::from(u32::MAX)
        || fo != HEADER_BYTES as u64
        || files.checked_mul(32).and_then(|n| fo.checked_add(n)) != Some(co)
        || chunks.checked_mul(8).and_then(|n| co.checked_add(n)) != Some(vo)
        || vo.checked_add(u64::from(count) * 8) != Some(so)
        || so.checked_add(sl) != Some(index_row.size)
    {
        return Err(invalid("Invalid ZSTD index geometry"));
    }

    // Only the header and bounded volume-size table are needed here.
    // Full archive validation remains the existing runtime's responsibility.
    index.seek(SeekFrom::Start(vo))?;

    let mut volumes = BTreeMap::new();

    for number in 0..count {
        let mut size = [0u8; 8];
        index.read_exact(&mut size)?;

        let size = u64::from_le_bytes(size);

        if !(65..=4294901760u64).contains(&size) {
            return Err(invalid("Invalid ZSTD volume size"));
        }

        let name = format!("ampr_zstd-{number:03}.pak");

        let row = catalogue
            .lookup(&join(root, &name))
            .ok_or_else(|| invalid("Archive volume missing from catalogue"))?;

        if row.root != index_row.root || row.size != size {
            return Err(invalid("Archive volume revision mismatch"));
        }

        volumes.insert(name.into_bytes(), (number, size));
    }

    verify_row(index_row, &index)?;

    // Path-independent revision signature based on actual index header,
    // declared payload CRC, length and the reported content version.
    let mut digest = Sha256::new();
    digest.update(b"MonkeyTitleProfile1");
    digest.update(head);
    digest.update(index_row.size.to_le_bytes());

    if let Some(version) = content_version.as_ref() {
        digest.update(version.as_bytes());
    }

    Ok(Resolved {
        id: ProfileId {
            schema: 1,
            title_id: title.to_owned(),
            archive: hex(archive),
            revision: hex(&digest.finalize()),
            content_version,
        },
        volumes,
    })
}

pub(crate) fn atomic_write(path: &Path, bytes: &[u8]) -> io::Result<()> {
    static NEXT: AtomicU64 = AtomicU64::new(0);

    let parent = path.parent()
        .ok_or_else(|| invalid("Missing profile parent"))?;

    fs::create_dir_all(parent)?;

    for _ in 0..128 {
        let id = NEXT.fetch_add(1, Ordering::Relaxed);

        let temp = parent.join(format!(
            ".learning-{}-{id}.tmp",
            std::process::id()
        ));

        let mut options = OpenOptions::new();
        options.write(true).create_new(true);

        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }

        let mut file = match options.open(&temp) {
            Ok(file) => file,
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        };

        let written = file.write_all(bytes).and_then(|_| file.sync_all());
        drop(file);

        let result = written.and_then(|_| {
            crate::platform::replace_file(&temp, path)
        });

        if result.is_err() {
            let _ = fs::remove_file(&temp);
        }

        return result;
    }

    Err(io::Error::other("Unable to allocate learning temporary file"))
}

fn ensure_manifest(base: &Path, id: &ProfileId) -> io::Result<()> {
    let path = id.directory(base).join("profile.json");

    match File::open(&path) {
        Ok(file) => {
            let mut data = Vec::new();
            file.take(4097).read_to_end(&mut data)?;

            if data.len() > 4096 {
                return Err(invalid("Oversized profile manifest"));
            }

            let existing: ProfileId =
                serde_json::from_slice(&data).map_err(io::Error::other)?;

            if existing != *id {
                return Err(invalid("Persistent profile identity mismatch"));
            }

            Ok(())
        }

        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            let bytes = serde_json::to_vec_pretty(id)
                .map_err(io::Error::other)?;

            atomic_write(&path, &bytes)
        }

        Err(e) => Err(e),
    }
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct ShardKey {
    id: ProfileId,
    volume: u32,
    shard: u32,
}

impl ShardKey {
    fn path(&self, base: &Path) -> PathBuf {
        self.id.directory(base)
            .join("blocks")
            .join(format!(
                "v{:04}-s{:06}.bin",
                self.volume, self.shard
            ))
    }
}

fn read_shard(path: &Path) -> io::Result<Rows> {
    let file = match File::open(path) {
        Ok(file) => file,
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            return Ok(Rows::new());
        }
        Err(e) => return Err(e),
    };

    let mut b = Vec::new();

    file.take(SHARD_LIMIT as u64 + 1)
        .read_to_end(&mut b)?;

    if b.len() < 40
        || b.len() > SHARD_LIMIT
        || &b[..8] != SHARD_MAGIC
        || (b.len() - 40) % RECORD_BYTES != 0
    {
        return Err(invalid("Invalid learning shard"));
    }

    let end = b.len() - 32;

    if Sha256::digest(&b[..end]).as_slice() != &b[end..] {
        return Err(invalid("Learning shard checksum mismatch"));
    }

    let mut rows = Rows::new();

    for record in b[8..end].chunks_exact(RECORD_BYTES) {
        let block = le32(record, 0);

        if block >= SHARD_BLOCKS || rows.contains_key(&block) {
            return Err(invalid("Invalid learning block index"));
        }

        let mut stats = [0u64; COUNTERS];

        for (i, counter) in stats.iter_mut().enumerate() {
            *counter = le64(record, 4 + i * 8);
        }

        rows.insert(block, stats);
    }

    Ok(rows)
}

fn write_shard(path: &Path, rows: &Rows) -> io::Result<()> {
    if rows.len() > SHARD_BLOCKS as usize {
        return Err(invalid("Learning shard exceeds block limit"));
    }

    let mut bytes = SHARD_MAGIC.to_vec();

    for (&block, counters) in rows {
        if block >= SHARD_BLOCKS {
            return Err(invalid("Invalid learning block index"));
        }

        bytes.extend_from_slice(&block.to_le_bytes());

        for counter in counters {
            bytes.extend_from_slice(&counter.to_le_bytes());
        }
    }

    let checksum = Sha256::digest(&bytes);
    bytes.extend_from_slice(&checksum);

    atomic_write(path, &bytes)
}

// hits, bytes, LAN, USB, SSD,
// latency samples/sum/peak, queue samples/sum/peak,
// last observation (Unix seconds; zero if unavailable).
fn merge(row: &mut Counters, delta: &Counters) {
    for i in 0..COUNTERS {
        row[i] = if matches!(i, 7 | 10 | 11) {
            row[i].max(delta[i])
        } else {
            row[i].saturating_add(delta[i])
        };
    }
}

/// Read only previously persisted observations for this verified revision.
fn read_history(base: &Path, resolved: &Resolved) -> io::Result<ProfileHistory> {
    let directory = resolved.id.directory(base).join("blocks");

    let mut result = ProfileHistory {
        title_id: resolved.id.title_id.clone(),
        revision: resolved.id.revision.clone(),
        total_hot: 0,
        rows: BTreeMap::new(),
    };

    let entries = match fs::read_dir(&directory) {
        Ok(entries) => entries,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(result),
        Err(e) => return Err(e),
    };

    let volumes: BTreeMap<u32, (&Vec<u8>, u64)> = resolved.volumes.iter()
        .map(|(name, (number, size))| (*number, (name, *size)))
        .collect();

    // Smallest element is removed when the working-set limit is reached.
    // The disk history is not changed by this process.
    let mut selected: BTreeSet<(u64, u64, Reverse<Block>)> = BTreeSet::new();

    for entry in entries {
        let entry = entry?;
        let os_name = entry.file_name();

        let Some(name) = os_name.to_str() else {
            continue;
        };

        if name.starts_with('.') || !name.ends_with(".bin") {
            continue;
        }

        if !entry.file_type()?.is_file() {
            return Err(invalid("Invalid history shard file type"));
        }

        let stem = name.strip_suffix(".bin").unwrap();

        let (volume, shard) = stem.split_once("-s")
            .ok_or_else(|| invalid("Invalid history shard name"))?;

        let volume: u32 = volume.strip_prefix('v')
            .ok_or_else(|| invalid("Missing history volume prefix"))?
            .parse()
            .map_err(|_| invalid("Invalid history volume number"))?;

        let shard: u32 = shard.parse()
            .map_err(|_| invalid("Invalid history shard number"))?;

        if name != format!("v{volume:04}-s{shard:06}.bin") {
            return Err(invalid("Noncanonical history shard name"));
        }

        let (volume_name, volume_bytes) = volumes.get(&volume)
            .ok_or_else(|| invalid("History refers to unknown volume"))?;

        let base_block = shard.checked_mul(SHARD_BLOCKS)
            .ok_or_else(|| invalid("History block overflow"))?;

        if u64::from(base_block) * BLOCK_BYTES >= *volume_bytes {
            return Err(invalid("History shard lies outside volume"));
        }

        for (local_block, stats) in read_shard(&entry.path())? {
            let number = base_block.checked_add(local_block)
                .ok_or_else(|| invalid("History block overflow"))?;

            if u64::from(number) * BLOCK_BYTES >= *volume_bytes {
                return Err(invalid("History block lies outside volume"));
            }

            if stats[0] < MIN_HITS {
                continue;
            }

            result.total_hot = result.total_hot.saturating_add(1);

            selected.insert((
                stats[0],
                stats[11],
                Reverse(Block {
                    volume: (*volume_name).clone(),
                    block: number,
                }),
            ));

            if selected.len() > MAX_HISTORY_ROWS {
                selected.pop_first();
            }
        }
    }

    for (hits, last_seen_unix, Reverse(block)) in selected {
        result.rows.insert(block, HistoricalEvidence {
            hits,
            last_seen_unix,
        });
    }

    Ok(result)
}

struct CachedIdentity {
    checked: Instant,
    resolved: Arc<Resolved>,
    history_loaded: bool,
    history_error: Option<String>,
}

pub struct PersistentLearning {
    base: PathBuf,
    catalogue: Option<Arc<Catalogue>>,
    identities: BTreeMap<(Vec<u8>, [u8; 16], u64), CachedIdentity>,
    pending: BTreeMap<ShardKey, Rows>,
    latest: Option<ProfileId>,
    history_update: Option<(SessionKey, Option<ProfileHistory>)>,
    history_error: Option<String>,
    last_flush: Instant,
    saved_rows: u64,
    failed_batches: u64,
}

impl PersistentLearning {
    pub fn new(base: PathBuf) -> Self {
        Self {
            base,
            catalogue: None,
            identities: BTreeMap::new(),
            pending: BTreeMap::new(),
            latest: None,
            history_update: None,
            history_error: None,
            last_flush: Instant::now(),
            saved_rows: 0,
            failed_batches: 0,
        }
    }

    fn pending_count(&self) -> usize {
        self.pending.values().map(Rows::len).sum()
    }

    fn identity(
        &mut self,
        catalogue: Arc<Catalogue>,
        batch: &Batch,
        now: Instant,
    ) -> io::Result<Arc<Resolved>> {
        if !self.catalogue.as_ref().is_some_and(|old| {
            Arc::ptr_eq(old, &catalogue)
        }) {
            self.identities.clear();
            self.catalogue = Some(Arc::clone(&catalogue));
        }

        let key = (batch.root.clone(), batch.archive, batch.session);

        if let Some(entry) = self.identities.get(&key) {
            if now.saturating_duration_since(entry.checked) < IDENTITY_TTL {
                self.history_error = entry.history_error.clone();
                return Ok(Arc::clone(&entry.resolved));
            }
        }

        let resolved = Arc::new(resolve(&catalogue, batch)?);
        ensure_manifest(&self.base, &resolved.id)?;

        let already_loaded = self.identities.get(&key)
            .is_some_and(|entry| {
                entry.history_loaded && entry.resolved.id == resolved.id
            });

        let history_loaded = if already_loaded {
            self.history_error = None;
            true
        } else {
            let session = SessionKey {
                archive: batch.archive,
                root: batch.root.clone(),
                session: batch.session,
            };

            // Load before adding observations from this incoming batch.
            match read_history(&self.base, &resolved) {
                Ok(history) => {
                    self.history_error = None;
                    self.history_update = Some((session, Some(history)));
                    true
                }

                Err(error) => {
                    self.history_error = Some(error.to_string());
                    self.history_update = Some((session, None));
                    false
                }
            }
        };

        if self.identities.len() >= MAX_IDENTITIES {
            if let Some(old) = self.identities.iter()
                .min_by_key(|(_, entry)| entry.checked)
                .map(|(key, _)| key.clone())
            {
                self.identities.remove(&old);
            }
        }

        self.identities.insert(
            key,
            CachedIdentity {
                checked: now,
                resolved: Arc::clone(&resolved),
                history_loaded,
                history_error: self.history_error.clone(),
            },
        );

        Ok(resolved)
    }

    pub fn observe(
        &mut self,
        catalogue: Arc<Catalogue>,
        mode: TelemetryMode,
        batch: &Batch,
    ) -> io::Result<()> {
        if !mode.enabled() {
            return Ok(());
        }

        self.history_update = None;

        let result = self.observe_inner(catalogue, mode, batch);

        if result.is_err() {
            self.failed_batches = self.failed_batches.saturating_add(1);

            // Never retain historical authority after an identity failure.
            if self.latest.is_none() {
                self.history_update = Some((
                    SessionKey {
                        archive: batch.archive,
                        root: batch.root.clone(),
                        session: batch.session,
                    },
                    None,
                ));
            }
        }

        result
    }

    fn observe_inner(
        &mut self,
        catalogue: Arc<Catalogue>,
        mode: TelemetryMode,
        batch: &Batch,
    ) -> io::Result<()> {
        let now = Instant::now();

        self.latest = None;

        let identity = self.identity(catalogue, batch, now)?;
        self.latest = Some(identity.id.clone());

        let timestamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);

        let mut delta: BTreeMap<ShardKey, Rows> = BTreeMap::new();

        for event in &batch.events {
            if !event.ok || event.length == 0 {
                continue;
            }

            let Some(name) = batch.volumes.get(&event.volume) else {
                continue;
            };

            let Some(&(volume, volume_bytes)) = identity.volumes.get(name) else {
                continue;
            };

            let Some(end) = event.offset.checked_add(u64::from(event.length)) else {
                continue;
            };

            if end > volume_bytes {
                continue;
            }

            let first = event.offset / BLOCK_BYTES;
            let last = (end - 1) / BLOCK_BYTES;

            if last - first + 1 > MAX_BLOCKS_PER_EVENT {
                continue;
            }

            for block in first..=last {
                let block: u32 = block.try_into()
                    .map_err(|_| invalid("Block number overflow"))?;

                let offset = u64::from(block) * BLOCK_BYTES;
                let bytes = end.min(offset + BLOCK_BYTES)
                    - event.offset.max(offset);

                let key = ShardKey {
                    id: identity.id.clone(),
                    volume,
                    shard: block / SHARD_BLOCKS,
                };

                let mut sample = [0u64; COUNTERS];

                sample[0] = 1;
                sample[1] = bytes;

                sample[match event.source {
                    Source::Lan => 2,
                    Source::Usb => 3,
                    Source::Ssd => 4,
                }] = 1;

                if mode.deep() {
                    let latency = u64::from(event.latency_us);

                    sample[5] = 1;
                    sample[6] = latency;
                    sample[7] = latency;

                    if let Some(queue) = event.timing.and_then(|t| t.queue_us()) {
                        sample[8] = 1;
                        sample[9] = queue;
                        sample[10] = queue;
                    }
                }

                sample[11] = timestamp;

                merge(
                    delta.entry(key)
                        .or_default()
                        .entry(block % SHARD_BLOCKS)
                        .or_default(),
                    &sample,
                );
            }
        }

        let additional: usize = delta.values().map(Rows::len).sum();

        if self.pending_count().saturating_add(additional) > MAX_PENDING {
            // Do not discard dirty rows when storage is unavailable.
            self.flush()?;
        }

        if additional > MAX_PENDING {
            return Err(invalid("Learning batch exceeds pending limit"));
        }

        for (key, rows) in delta {
            let target = self.pending.entry(key).or_default();

            for (block, stats) in rows {
                merge(target.entry(block).or_default(), &stats);
            }
        }

        if self.pending_count() >= FLUSH_THRESHOLD
            || now.saturating_duration_since(self.last_flush) >= FLUSH_TIME
        {
            self.flush()?;
        }

        Ok(())
    }

    pub fn flush(&mut self) -> io::Result<()> {
        while let Some(key) = self.pending.keys().next().cloned() {
            let path = key.path(&self.base);
            let mut disk = read_shard(&path)?;

            let delta = &self.pending[&key];

            for (&block, stats) in delta {
                merge(disk.entry(block).or_default(), stats);
            }

            // Do not remove pending data until the replacement succeeds.
            write_shard(&path, &disk)?;

            self.saved_rows = self.saved_rows.saturating_add(delta.len() as u64);
            self.pending.remove(&key);
        }

        self.last_flush = Instant::now();
        Ok(())
    }

    /// Transfer the verified historical view to the live Planner once.
    pub fn take_history_update(
        &mut self,
    ) -> Option<(SessionKey, Option<ProfileHistory>)> {
        self.history_update.take()
    }

    pub fn summary(&self, error: Option<&io::Error>) -> serde_json::Value {
        serde_json::json!({
            "available": error.is_none(),
            "enabled": true,
            "profile": self.latest,
            "pending_blocks": self.pending_count(),
            "saved_row_updates": self.saved_rows,
            "failed_batches": self.failed_batches,
            "error": error.map(|e| e.to_string()),
            "history_error": self.history_error,
            "storage": self.base.display().to_string(),
            "map_synchronized": false,
            "persistent_eviction_history": true
        })
    }
}


// A received inventory is an observation of a console's published map.
// It is not the desired SSD plan and never authorizes a future read.


// Server-owned desired map, independent of any console's observed map.
//
// Existing rows retain their order and are never removed by this stage.
// Future replacement/eviction policy must explicitly authorize changes.

const DESIRED_MAGIC: &[u8; 8] = b"MSDDM001";
const DESIRED_HEAD: usize = 8 + 32 + 64 + 4;
const DESIRED_RECORD: usize = 8;
const DESIRED_MAX: usize = crate::ssd_planner::MAX_MAP_BLOCKS as usize;
const DESIRED_LIMIT: usize =
    DESIRED_HEAD + DESIRED_MAX * DESIRED_RECORD + 32;

const DESIRED_REFRESH: Duration = Duration::from_secs(10);

/// Ranking evidence must belong to the same verified title revision.
/// Ordered candidates are recommendations, not measured SSD savings.
pub struct DesiredEvidence {
    pub title_id: String,
    pub revision: String,
    pub candidates: Vec<Block>,
}

type DesiredBlock = (u16, u32);
type DesiredCapacity = (Option<u32>, Option<u32>);

fn desired_path(base: &Path, id: &ProfileId) -> PathBuf {
    id.directory(base).join("ssd-map").join("desired.bin")
}

fn volume_sizes(resolved: &Resolved) -> BTreeMap<u32, u64> {
    resolved.volumes.values()
        .map(|(number, size)| (*number, *size))
        .collect()
}

fn valid_desired_block(
    sizes: &BTreeMap<u32, u64>,
    row: DesiredBlock,
) -> bool {
    row.1 < 1 << 24
        && sizes.get(&u32::from(row.0)).is_some_and(|size| {
            u64::from(row.1) * BLOCK_BYTES < *size
        })
}

fn read_desired(
    base: &Path,
    resolved: &Resolved,
) -> io::Result<Option<Vec<DesiredBlock>>> {
    let path = desired_path(base, &resolved.id);

    let file = match File::open(&path) {
        Ok(file) => file,

        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            return Ok(None);
        }

        Err(e) => return Err(e),
    };

    let mut bytes = Vec::new();

    file.take(DESIRED_LIMIT as u64 + 1)
        .read_to_end(&mut bytes)?;

    if bytes.len() < DESIRED_HEAD + 32
        || bytes.len() > DESIRED_LIMIT
        || &bytes[..8] != DESIRED_MAGIC
        || &bytes[8..40] != resolved.id.archive.as_bytes()
        || &bytes[40..104] != resolved.id.revision.as_bytes()
    {
        return Err(invalid("Invalid desired map identity"));
    }

    let count = u32::from_be_bytes(
        bytes[104..108].try_into().unwrap()
    ) as usize;

    if count > DESIRED_MAX
        || bytes.len() != DESIRED_HEAD + count * DESIRED_RECORD + 32
    {
        return Err(invalid("Invalid desired map size"));
    }

    let end = bytes.len() - 32;

    if Sha256::digest(&bytes[..end]).as_slice() != &bytes[end..] {
        return Err(invalid("Desired map checksum mismatch"));
    }

    let sizes = volume_sizes(resolved);
    let mut seen = BTreeSet::new();
    let mut rows = Vec::with_capacity(count);

    for raw in bytes[DESIRED_HEAD..end].chunks_exact(DESIRED_RECORD) {
        let volume = u16::from_le_bytes(
            raw[..2].try_into().unwrap()
        );

        let block = le32(raw, 4);
        let row = (volume, block);

        if raw[2..4] != [0; 2]
            || !valid_desired_block(&sizes, row)
            || !seen.insert(row)
        {
            return Err(invalid("Invalid or duplicate desired map record"));
        }

        rows.push(row);
    }

    Ok(Some(rows))
}

fn write_desired(
    base: &Path,
    resolved: &Resolved,
    rows: &[DesiredBlock],
) -> io::Result<()> {
    if rows.len() > DESIRED_MAX
        || resolved.id.archive.len() != 32
        || resolved.id.revision.len() != 64
    {
        return Err(invalid("Invalid desired map size or identity"));
    }

    let sizes = volume_sizes(resolved);
    let mut seen = BTreeSet::new();

    let mut bytes = DESIRED_MAGIC.to_vec();

    bytes.extend_from_slice(resolved.id.archive.as_bytes());
    bytes.extend_from_slice(resolved.id.revision.as_bytes());
    bytes.extend_from_slice(&(rows.len() as u32).to_be_bytes());

    for &row in rows {
        if !valid_desired_block(&sizes, row) || !seen.insert(row) {
            return Err(invalid("Invalid desired map row"));
        }

        bytes.extend_from_slice(&row.0.to_le_bytes());
        bytes.extend_from_slice(&[0; 2]);
        bytes.extend_from_slice(&row.1.to_le_bytes());
    }

    let checksum = Sha256::digest(&bytes);

    bytes.extend_from_slice(&checksum);

    ensure_manifest(base, &resolved.id)?;
    atomic_write(&desired_path(base, &resolved.id), &bytes)
}

// Separate, title/revision-scoped durable eviction history.
// 0: reserved, not proof of deletion.
// 1: subsequently observed absent in a complete title inventory.
// 2: subsequently observed resident again.
//
// Every state permanently protects the row from a new automatic
// eviction grant. Learning observations remain completely unchanged.
type EvictionHistory = BTreeMap<DesiredBlock, u8>;

const EVICTION_MAGIC: &[u8; 8] = b"MSEVG001";

fn eviction_path(base: &Path, id: &ProfileId) -> PathBuf {
    id.directory(base).join("ssd-map").join("eviction-guard.bin")
}

fn read_evictions(
    base: &Path,
    resolved: &Resolved,
) -> io::Result<EvictionHistory> {
    let path = eviction_path(base, &resolved.id);

    let file = match File::open(path) {
        Ok(file) => file,
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            return Ok(BTreeMap::new());
        }
        Err(e) => return Err(e),
    };

    let mut bytes = Vec::new();

    file.take(DESIRED_LIMIT as u64 + 1)
        .read_to_end(&mut bytes)?;

    if bytes.len() < DESIRED_HEAD + 32
        || bytes.len() > DESIRED_LIMIT
        || &bytes[..8] != EVICTION_MAGIC
        || &bytes[8..40] != resolved.id.archive.as_bytes()
        || &bytes[40..104] != resolved.id.revision.as_bytes()
    {
        return Err(invalid("Invalid eviction history identity"));
    }

    let count = u32::from_be_bytes(
        bytes[104..108].try_into().unwrap()
    ) as usize;

    if count > DESIRED_MAX
        || bytes.len() != DESIRED_HEAD + count * DESIRED_RECORD + 32
    {
        return Err(invalid("Invalid eviction history size"));
    }

    let end = bytes.len() - 32;

    if Sha256::digest(&bytes[..end]).as_slice() != &bytes[end..] {
        return Err(invalid("Eviction history checksum mismatch"));
    }

    let sizes = volume_sizes(resolved);
    let mut history = BTreeMap::new();

    for raw in bytes[DESIRED_HEAD..end].chunks_exact(DESIRED_RECORD) {
        let row = (
            u16::from_le_bytes(raw[..2].try_into().unwrap()),
            le32(raw, 4),
        );

        if raw[2] > 2
            || raw[3] != 0
            || !valid_desired_block(&sizes, row)
            || history.insert(row, raw[2]).is_some()
        {
            return Err(invalid("Invalid eviction history row"));
        }
    }

    Ok(history)
}

fn write_evictions(
    base: &Path,
    resolved: &Resolved,
    history: &EvictionHistory,
) -> io::Result<()> {
    if history.len() > DESIRED_MAX {
        return Err(invalid("Eviction protection history is full"));
    }

    let sizes = volume_sizes(resolved);

    let mut bytes = EVICTION_MAGIC.to_vec();

    bytes.extend_from_slice(resolved.id.archive.as_bytes());
    bytes.extend_from_slice(resolved.id.revision.as_bytes());
    bytes.extend_from_slice(&(history.len() as u32).to_be_bytes());

    for (&row, &state) in history {
        if state > 2 || !valid_desired_block(&sizes, row) {
            return Err(invalid("Invalid eviction protection record"));
        }

        bytes.extend_from_slice(&row.0.to_le_bytes());
        bytes.extend_from_slice(&[state, 0]);
        bytes.extend_from_slice(&row.1.to_le_bytes());
    }

    let checksum = Sha256::digest(&bytes);
    bytes.extend_from_slice(&checksum);

    ensure_manifest(base, &resolved.id)?;
    atomic_write(&eviction_path(base, &resolved.id), &bytes)
}

fn observe_evictions(
    base: &Path,
    resolved: &Resolved,
    observed: &BTreeSet<DesiredBlock>,
) -> io::Result<serde_json::Value> {
    let mut history = read_evictions(base, resolved)?;
    let mut changed = false;

    for (&row, stage) in history.iter_mut() {
        if *stage == 0 && !observed.contains(&row) {
            *stage = 1;
            changed = true;
        } else if *stage == 1 && observed.contains(&row) {
            *stage = 2;
            changed = true;
        }
    }

    if changed {
        write_evictions(base, resolved, &history)?;
    }

    Ok(serde_json::json!({
        "available": true,
        "protected_blocks": history.len(),
        "subsequently_observed_absent": history.values()
            .filter(|&&stage| stage >= 1).count(),
        "subsequently_observed_resident_again": history.values()
            .filter(|&&stage| stage == 2).count(),
        "protected_resident_blocks": history.keys()
            .filter(|row| observed.contains(*row)).count(),
        "scope": "verified_title_revision_inventories",
        "automatic_repeat_eviction_allowed": false
    }))
}

fn historically_protected(
    base: &Path,
    resolved: &Resolved,
    row: DesiredBlock,
) -> io::Result<bool> {
    let key = ShardKey {
        id: resolved.id.clone(),
        volume: u32::from(row.0),
        shard: row.1 / SHARD_BLOCKS,
    };

    let rows = read_shard(&key.path(base))?;

    let Some(stats) = rows.get(&(row.1 % SHARD_BLOCKS)) else {
        return Ok(false);
    };

    if stats[0] >= MIN_HITS {
        return Ok(true);
    }

    if stats[0] == 0 {
        return Ok(false);
    }

    // Unknown observation time cannot establish that a used block is old.
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()
        .map(|t| t.as_secs());

    Ok(stats[11] == 0 || now.is_none_or(|now| {
        now.saturating_sub(stats[11]) < 24 * 60 * 60
    }))
}

pub struct ShrinkReservation {
    pub base_used: u32,
    pub target_mib: u32,
    pub rows: Vec<u8>,
}

/// Read-only physical shrink proposal. Neither a reservation
/// nor a command, and never evidence of measured SSD benefit.
struct ShrinkPreview {
    state: crate::ssd_planner::ConsoleState,
    reason: &'static str,
    requested_blocks: u32,
    candidate_slots: Vec<u32>,
}

fn shrink_basis(
    report: &crate::control_wire::SyncRequest<'_>,
) -> Option<crate::ssd_planner::ConsoleState> {
    use crate::control_wire::*;

    if report.active_mode != MODE_PREPARATION
        || report.usb_state != USB_PREPARATION
        || report.learning_mode != 0
        || report.ack_id != 0
        || report.ack_state != ACK_NONE
        || report.build_done != 0
        || report.build_total != 0
    {
        return None;
    }

    Some(crate::ssd_planner::ConsoleState::from_sync(report))
}

/// Select from a complete, verified physical inventory.
///
/// A lower configured target may exclude rows outside the active
/// desired prefix. Actual filesystem pressure alone may only select
/// rows outside the entire persistent desired map.
///
/// No desired record or learning history is modified.
fn preview_shrink(
    desired: &[DesiredBlock],
    records: &[u8],
    state: crate::ssd_planner::ConsoleState,
) -> Option<ShrinkPreview> {
    preview_shrink_filtered(
        desired, records, state, &BTreeSet::new(),
    )
}

fn preview_shrink_filtered(
    desired: &[DesiredBlock],
    records: &[u8],
    state: crate::ssd_planner::ConsoleState,
    guard: &BTreeSet<DesiredBlock>,
) -> Option<ShrinkPreview> {
    use crate::control_wire::INVENTORY_RECORD;
    use crate::ssd_planner::{
        CAPACITY_STEP_MIB, FREE_RESERVE_BYTES, MAX_MAP_MIB,
    };

    // Require known, internally consistent physical limits.
    state.copy_room_blocks()?;

    let used = state.used_blocks?;
    let min = state.min_mib?;
    let target = state.target_mib?;
    let max = state.max_mib?;
    let free = state.free_bytes?;

    if desired.is_empty()
        || desired.len() > DESIRED_MAX
        || max > MAX_MAP_MIB
        || min > target
        || target > max
        || records.len() != used as usize * INVENTORY_RECORD
    {
        return None;
    }

    let target_slots = target.checked_mul(4)?;
    let min_slots = min.checked_mul(4)?;

    let (reason, requested, protected_count) =
        if used > target_slots {
            (
                "configured_capacity",
                used - target_slots,
                desired.len().min(target_slots as usize),
            )
        } else if free < FREE_RESERVE_BYTES {
            let deficit = FREE_RESERVE_BYTES - free;

            (
                "filesystem_reserve",
                u32::try_from(deficit.div_ceil(BLOCK_BYTES)).ok()?,
                desired.len(),
            )
        } else {
            return None;
        };

    let requested = requested
        .min(used.saturating_sub(min_slots))
        .min(CAPACITY_STEP_MIB.saturating_mul(4));

    if requested == 0 {
        return None;
    }

    let protected: BTreeSet<_> = desired.iter()
        .take(protected_count)
        .copied()
        .collect();

    // Prefer later physical slots. A future executor must validate
    // the exact inventory and obtain a fresh, exclusive reservation.
    let mut candidate_slots = Vec::new();

    for (slot, row) in records
        .chunks_exact(INVENTORY_RECORD)
        .enumerate()
        .rev()
    {
        let volume = u16::from_le_bytes(
            row[..2].try_into().unwrap()
        );

        let block = le32(row, 4);

        if protected.contains(&(volume, block))
            || guard.contains(&(volume, block))
        {
            continue;
        }

        candidate_slots.push(u32::try_from(slot).ok()?);

        if candidate_slots.len() == requested as usize {
            break;
        }
    }

    Some(ShrinkPreview {
        state,
        reason,
        requested_blocks: requested,
        candidate_slots,
    })
}

struct DesiredReconciliation {
    desired: usize,
    resident: usize,
    outside_desired: usize,
    missing: Vec<DesiredBlock>,
    copyable: Vec<DesiredBlock>,
    capacity: DesiredCapacity,
    shrink_preview: Option<ShrinkPreview>,
}

fn reconcile_desired(
    base: &Path,
    resolved: &Resolved,
    observed: &BTreeSet<DesiredBlock>,
    state: crate::ssd_planner::ConsoleState,
    evidence: Option<&DesiredEvidence>,
    shrink_records: Option<&[u8]>,
) -> io::Result<Option<DesiredReconciliation>> {
    let capacity = (
        state.target_mib,
        state.copy_room_blocks(),
    );

    let target_slots = state.target_mib
        .filter(|mib| *mib <= crate::ssd_planner::MAX_MAP_MIB)
        .map(|mib| mib as usize * 4);

    let evidence = evidence.filter(|evidence| {
        evidence.title_id == resolved.id.title_id
            && evidence.revision == resolved.id.revision
    });

    // A corrupted existing file is an error, not an empty map to replace.
    let loaded = read_desired(base, resolved)?;
    let existed = loaded.is_some();

    if !existed && (evidence.is_none() || target_slots.is_none()) {
        return Ok(None);
    }

    let mut desired = loaded.unwrap_or_default();
    let before = desired.len();

    let mut seen: BTreeSet<_> = desired.iter().copied().collect();
    let sizes = volume_sizes(resolved);

    if let (Some(limit), Some(evidence)) = (target_slots, evidence) {
        // Conservative initial policy: grow within target capacity, but
        // never reorder or delete previously selected rows.
        for candidate in evidence.candidates.iter().take(DESIRED_MAX) {
            if desired.len() >= limit.min(DESIRED_MAX) {
                break;
            }

            let Some(&(volume, _)) =
                resolved.volumes.get(&candidate.volume)
            else {
                continue;
            };

            let Ok(volume) = u16::try_from(volume) else {
                continue;
            };

            let row = (volume, candidate.block);

            if valid_desired_block(&sizes, row) && seen.insert(row) {
                desired.push(row);
            }
        }
    }

    if !existed || desired.len() != before {
        write_desired(base, resolved, &desired)?;
    }

    let missing: Vec<_> = desired.iter().copied()
        .filter(|row| !observed.contains(row))
        .collect();

    let resident = desired.len() - missing.len();

    // Missing and immediately copyable are deliberately different.
    // Unknown free space never authorizes or estimates write room.
    let copyable = match (target_slots, capacity.1) {
        (Some(limit), Some(room)) => {
            desired.iter().copied()
                .take(limit)
                .filter(|row| !observed.contains(row))
                .take(room as usize)
                .collect()
        }

        _ => Vec::new(),
    };

    Ok(Some(DesiredReconciliation {
        desired: desired.len(),
        resident,
        outside_desired: observed.len().saturating_sub(resident),
        missing,
        copyable,
        capacity,
        shrink_preview: shrink_records.and_then(|records| {
            preview_shrink(&desired, records, state)
        }),
    }))
}

const INVENTORY_UPLOADS: usize = 4;
const INVENTORY_TTL: Duration = Duration::from_secs(30);

struct InventoryUpload {
    epoch: u64,
    total: u32,
    resolved: Resolved,
    records: Vec<u8>,
    keys: BTreeSet<(u16, u32)>,
    touched: Instant,
    committed: bool,
    current: bool,
    last_report_sequence: u64,
    capacity: Option<DesiredCapacity>,
    shrink_basis: Option<crate::ssd_planner::ConsoleState>,
    last_reconcile: Option<Instant>,
    reconciliation: Option<DesiredReconciliation>,
    plan_error: Option<String>,
    preparation_evidence: Option<DesiredEvidence>,
}

pub struct InventoryStore {
    base: PathBuf,
    uploads: BTreeMap<crate::control_sync::SyncKey, InventoryUpload>,
    latest: Option<serde_json::Value>,
    last_shrink: Option<serde_json::Value>,
}

impl InventoryStore {
    pub fn new(base: PathBuf) -> Self {
        Self {
            base,
            uploads: BTreeMap::new(),
            latest: None,
            last_shrink: None,
        }
    }

    fn observed_path(
        base: &Path,
        id: &ProfileId,
        peer: std::net::IpAddr,
    ) -> PathBuf {
        // IP identifies an observed network endpoint, not a permanent
        // physical console identity. Never trust it for current residency.
        let endpoint = hex(peer.to_string().as_bytes());

        id.directory(base)
            .join("ssd-map")
            .join(format!("observed-{endpoint}.bin"))
    }

    pub fn accept(
        &mut self,
        catalogue: &Catalogue,
        key: &crate::control_sync::SyncKey,
        page: &crate::control_wire::InventoryPage<'_>,
        now: Instant,
    ) -> io::Result<u32> {
        use crate::control_wire::INVENTORY_RECORD;

        if !page.valid()
            || key.session.archive != page.archive
            || key.session.session != page.session
        {
            return Err(invalid("Inventory session mismatch"));
        }

        self.uploads.retain(|_, upload| {
            now.saturating_duration_since(upload.touched) < INVENTORY_TTL
        });

        let replace = match self.uploads.get(key) {
            Some(upload) => {
                if page.epoch < upload.epoch {
                    return Err(invalid("Stale inventory epoch"));
                }

                page.epoch > upload.epoch
            }

            None => true,
        };

        if replace {
            if page.start != 0 {
                return Err(invalid("Inventory must begin at zero"));
            }

            if !self.uploads.contains_key(key)
                && self.uploads.len() >= INVENTORY_UPLOADS
            {
                let victim = self.uploads.iter()
                    .filter(|(_, upload)| upload.committed)
                    .min_by_key(|(_, upload)| upload.touched)
                    .map(|(key, _)| key.clone());

                if let Some(victim) = victim {
                    self.uploads.remove(&victim);
                } else {
                    return Err(io::Error::new(
                        io::ErrorKind::WouldBlock,
                        "Inventory assembly capacity reached",
                    ));
                }
            }

            let resolved = resolve_identity(
                catalogue, &key.session.root, &page.archive,
            )?;

            self.uploads.insert(
                key.clone(),
                InventoryUpload {
                    epoch: page.epoch,
                    total: page.total,
                    resolved,
                    records: Vec::new(),
                    keys: BTreeSet::new(),
                    touched: now,
                    committed: false,
                    current: false,
                    last_report_sequence: 0,
                    capacity: None,
                    shrink_basis: None,
                    last_reconcile: None,
                    reconciliation: None,
                    plan_error: None,
                    preparation_evidence: None,
                },
            );
        }

        let upload = self.uploads.get_mut(key)
            .ok_or_else(|| invalid("Missing inventory assembly"))?;

        if upload.epoch != page.epoch || upload.total != page.total {
            return Err(invalid("Inventory snapshot changed"));
        }

        let current = (upload.records.len() / INVENTORY_RECORD) as u32;

        if page.start > current {
            return Err(invalid("Inventory page gap"));
        }

        if page.start < current {
            let from = page.start as usize * INVENTORY_RECORD;
            let to = page.end() as usize * INVENTORY_RECORD;

            if page.end() > current
                || &upload.records[from..to] != page.records
            {
                return Err(invalid("Conflicting inventory retry"));
            }
        } else {
            // Validate the entire page before modifying the assembly.
            let sizes: BTreeMap<u32, u64> = upload.resolved.volumes
                .values()
                .map(|(number, size)| (*number, *size))
                .collect();

            let mut keys = BTreeSet::new();

            for row in page.records.chunks_exact(INVENTORY_RECORD) {
                let volume = u16::from_le_bytes(
                    row[..2].try_into().unwrap()
                );

                let block = le32(row, 4);
                let length = le32(row, 8);

                let size = sizes.get(&u32::from(volume))
                    .ok_or_else(|| invalid("Unknown inventory volume"))?;

                let offset = u64::from(block) * BLOCK_BYTES;

                let expected = size.checked_sub(offset)
                    .ok_or_else(|| invalid("Inventory block outside volume"))?
                    .min(BLOCK_BYTES);

                if row[2..4] != [0; 2]
                    || block >= 1 << 24
                    || expected == 0
                    || u64::from(length) != expected
                    || upload.keys.contains(&(volume, block))
                    || !keys.insert((volume, block))
                {
                    return Err(invalid("Invalid or duplicate inventory record"));
                }
            }

            upload.records.extend_from_slice(page.records);
            upload.keys.extend(keys);
        }

        upload.touched = now;

        let count = (upload.records.len() / INVENTORY_RECORD) as u32;

        if count == upload.total && !upload.committed {
            // Revalidate the identity at publication time, not just at
            // the first packet of a potentially long transfer.
            let verified = resolve_identity(
                catalogue, &key.session.root, &page.archive,
            )?;

            if verified.id != upload.resolved.id
                || verified.volumes != upload.resolved.volumes
            {
                return Err(invalid("Title changed during inventory transfer"));
            }

            ensure_manifest(&self.base, &verified.id)?;

            let path = Self::observed_path(
                &self.base, &verified.id, key.peer,
            );

            let mut bytes = b"MSSDM001".to_vec();

            bytes.extend_from_slice(&page.archive);
            bytes.extend_from_slice(verified.id.revision.as_bytes());
            bytes.extend_from_slice(&page.session.to_be_bytes());
            bytes.extend_from_slice(&page.epoch.to_be_bytes());
            bytes.extend_from_slice(&count.to_be_bytes());
            bytes.extend_from_slice(&upload.records);

            let checksum = Sha256::digest(&bytes);
            bytes.extend_from_slice(&checksum);

            // Replace the previous complete observation atomically.
            // No incomplete inventory is written to the final path.
            atomic_write(&path, &bytes)?;

            upload.committed = true;
            upload.current = true;
            upload.last_report_sequence = page.sequence;

            let eviction_status = observe_evictions(
                &self.base, &verified, &upload.keys,
            ).unwrap_or_else(|e| serde_json::json!({
                "available": false,
                "error": e.to_string(),
                "automatic_repeat_eviction_allowed": false
            }));

            self.latest = Some(serde_json::json!({
                "title_id": verified.id.title_id,
                "archive": verified.id.archive,
                "revision": verified.id.revision,
                "peer": key.peer.to_string(),
                "session": page.session.to_string(),
                "epoch": page.epoch.to_string(),
                "published_blocks": count,
                "checksum": hex(&checksum),
                "saved_unix": SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .ok()
                    .map(|t| t.as_secs()),
                "eviction_guard": eviction_status,
                "payload_crc_remeasured": false
            }));
        }

        // A final-page ACK is issued only after durable publication.
        Ok(page.end())
    }


    /// A matching new heartbeat keeps a complete inventory current.
    /// A changed slot count invalidates it until a new full upload.
    ///
    /// Reconciliation is rate-limited independently of CONTROL_SYNC.
    pub fn reconcile_due(
        &mut self,
        key: &crate::control_sync::SyncKey,
        report: &crate::control_wire::SyncRequest<'_>,
        now: Instant,
    ) -> bool {
        let Some(upload) = self.uploads.get_mut(key) else {
            return false;
        };

        if !upload.committed
            || !upload.current
            || report.sequence <= upload.last_report_sequence
        {
            return false;
        }

        upload.last_report_sequence = report.sequence;

        if key.session.archive != report.archive
            || key.session.session != report.session
            || key.session.root.as_slice() != report.root
            || upload.total != report.used_blocks
        {
            upload.current = false;
            upload.reconciliation = None;
            upload.capacity = None;
            upload.shrink_basis = None;

            return false;
        }

        upload.touched = now;
        upload.shrink_basis = shrink_basis(report);

        let state = crate::ssd_planner::ConsoleState::from_sync(report);

        upload.capacity = Some((
            state.target_mib,
            state.copy_room_blocks(),
        ));

        if upload.last_reconcile.is_some_and(|at| {
            now.saturating_duration_since(at) < DESIRED_REFRESH
        }) {
            return false;
        }

        upload.last_reconcile = Some(now);
        true
    }

    /// Build a read-only comparison. Never issues copy or eviction commands.
    pub fn reconcile(
        &mut self,
        catalogue: &Catalogue,
        key: &crate::control_sync::SyncKey,
        report: &crate::control_wire::SyncRequest<'_>,
        evidence: Option<&DesiredEvidence>,
    ) -> io::Result<()> {
        let upload = self.uploads.get_mut(key)
            .ok_or_else(|| invalid("Missing inventory for desired map"))?;

        if !upload.committed
            || !upload.current
            || upload.total != report.used_blocks
            || upload.last_report_sequence != report.sequence
            || key.session.archive != report.archive
            || key.session.session != report.session
            || key.session.root.as_slice() != report.root
        {
            return Err(invalid("Desired map report is no longer current"));
        }

        let result = (|| {
            let verified = resolve_identity(
                catalogue,
                &key.session.root,
                &key.session.archive,
            )?;

            if verified.id != upload.resolved.id
                || verified.volumes != upload.resolved.volumes
            {
                upload.current = false;

                return Err(invalid("Desired map archive revision changed"));
            }

            let state =
                crate::ssd_planner::ConsoleState::from_sync(report);

            // No current game telemetry is needed to prepare a
            // previously learned title. Read verified saved history
            // once per inventory assembly, retaining existing desired
            // order and never deleting the persistent history.
            let evidence = if report.active_mode
                == crate::control_wire::MODE_PREPARATION
            {
                if upload.preparation_evidence.is_none() {
                    let history = read_history(&self.base, &verified)?;

                    let mut rows: Vec<_> =
                        history.rows.into_iter().collect();

                    rows.sort_unstable_by(|(ab, a), (bb, b)| {
                        b.hits.cmp(&a.hits)
                            .then_with(|| {
                                b.last_seen_unix.cmp(&a.last_seen_unix)
                            })
                            .then_with(|| ab.cmp(bb))
                    });

                    upload.preparation_evidence = Some(DesiredEvidence {
                        title_id: history.title_id,
                        revision: history.revision,
                        candidates: rows.into_iter()
                            .take(MAX_HISTORY_ROWS)
                            .map(|(block, _)| block)
                            .collect(),
                    });
                }

                upload.preparation_evidence.as_ref()
            } else {
                evidence
            };

            reconcile_desired(
                &self.base,
                &verified,
                &upload.keys,
                state,
                evidence,
                shrink_basis(report)
                    .filter(|basis| Some(*basis) == upload.shrink_basis)
                    .map(|_| upload.records.as_slice()),
            )
        })();

        match result {
            Ok(plan) => {
                upload.reconciliation = plan;
                upload.plan_error = None;
                Ok(())
            }

            Err(error) => {
                upload.reconciliation = None;
                upload.plan_error = Some(error.to_string());
                Err(error)
            }
        }
    }

    fn comparison_current(
        upload: &InventoryUpload,
        now: Instant,
    ) -> bool {
        upload.committed
            && upload.current
            && now.saturating_duration_since(upload.touched)
                < crate::control_sync::ACTIVE_TIMEOUT
            && upload.reconciliation.as_ref().is_some_and(|plan| {
                upload.capacity == Some(plan.capacity)
            })
    }

    /// Called only after the independent planner has reserved an
    /// exclusive short offline shrink window.
    pub fn reserve_shrink_for_report(
        &mut self,
        catalogue: &Catalogue,
        key: &crate::control_sync::SyncKey,
        sequence: u64,
        now: Instant,
        deadline: Instant,
    ) -> io::Result<ShrinkReservation> {
        use crate::control_wire::{
            INVENTORY_RECORD, SHRINK_MAX_ROWS,
        };

        let upload = self.uploads.get(key)
            .ok_or_else(|| invalid("Missing shrink inventory"))?;

        if now >= deadline
            || upload.last_report_sequence != sequence
            || !Self::comparison_current(upload, now)
        {
            return Err(invalid("Stale shrink inventory"));
        }

        let state = upload.shrink_basis
            .ok_or_else(|| invalid("Shrink requires idle preparation"))?;

        let target = state.target_mib
            .filter(|target| *target != 0)
            .ok_or_else(|| invalid("Unknown shrink target"))?;

        let verified = resolve_identity(
            catalogue, &key.session.root, &key.session.archive,
        )?;

        if verified.id != upload.resolved.id
            || verified.volumes != upload.resolved.volumes
        {
            return Err(invalid("Shrink archive revision changed"));
        }

        let desired = read_desired(&self.base, &verified)?
            .unwrap_or_default();

        // Invalid history must never silently become an empty guard.
        let mut history = read_evictions(&self.base, &verified)?;

        let guard: BTreeSet<_> = history.keys().copied().collect();

        let mut result = ShrinkReservation {
            base_used: upload.total,
            target_mib: target,
            rows: Vec::new(),
        };

        let preview = preview_shrink_filtered(
            &desired, &upload.records, state, &guard,
        );

        let reason = preview.as_ref()
            .map_or("no_eligible_blocks", |plan| plan.reason);

        if let Some(plan) = preview {
            // Bound synchronous history reads on the CONTROL worker.
            // Additional candidates can be considered on later slices.
            for slot in plan.candidate_slots.into_iter().take(128) {
                if Instant::now() >= deadline {
                    return Err(invalid("Shrink reservation expired"));
                }

                if result.rows.len() / 20 >= SHRINK_MAX_ROWS
                    || history.len() >= DESIRED_MAX
                {
                    break;
                }

                let start = slot as usize * INVENTORY_RECORD;

                let record = upload.records.get(
                    start..start + INVENTORY_RECORD
                ).ok_or_else(|| invalid("Shrink slot outside inventory"))?;

                let row = (
                    u16::from_le_bytes(record[..2].try_into().unwrap()),
                    le32(record, 4),
                );

                // Real pressure alone does not demote repeatedly or
                // recently used blocks, even outside the desired map.
                if plan.reason == "filesystem_reserve"
                    && historically_protected(
                        &self.base, &verified, row,
                    )?
                {
                    continue;
                }

                if history.contains_key(&row) {
                    continue;
                }

                history.insert(row, 0);

                result.rows.extend_from_slice(&slot.to_be_bytes());
                result.rows.extend_from_slice(record);
            }
        }

        if !result.rows.is_empty() {
            if Instant::now() >= deadline {
                return Err(invalid("Shrink grant expired before persistence"));
            }

            // Persist first, before any response authorizes deletion.
            // Even an ambiguous or interrupted grant is conservatively
            // protected against another automatic eviction.
            write_evictions(&self.base, &verified, &history)?;
        }

        self.last_shrink = Some(serde_json::json!({
            "title_id": verified.id.title_id,
            "revision": verified.id.revision,
            "reason": reason,
            "base_blocks": result.base_used,
            "reserved_blocks": result.rows.len() / 20,
            "protected_blocks": history.len(),
            "execution_confirmed": false,
            "persistent_repeat_eviction_guard": true
        }));

        Ok(result)
    }

    /// Future builder input. The caller must still acquire a build lease
    /// and revalidate actual device capacity before performing writes.
    pub fn preparation_copy_list(
        &self,
        key: &crate::control_sync::SyncKey,
        now: Instant,
    ) -> Option<Vec<Block>> {
        let upload = self.uploads.get(key)?;

        if !Self::comparison_current(upload, now) {
            return None;
        }

        let plan = upload.reconciliation.as_ref()?;

        Some(plan.copyable.iter().map(|&(volume, block)| {
            Block {
                volume: format!("ampr_zstd-{volume:03}.pak").into_bytes(),
                block,
            }
        }).collect())
    }

    /// A reservation must use the exact current heartbeat rather than
    /// merely a recently received map with a similar slot count.
    pub fn prepared_rows_for_report(
        &self,
        key: &crate::control_sync::SyncKey,
        sequence: u64,
        now: Instant,
    ) -> Option<Vec<Block>> {
        let upload = self.uploads.get(key)?;

        if upload.last_report_sequence != sequence {
            return None;
        }

        self.preparation_copy_list(key, now)
    }

    /// Distinguish an empty plan, missing rows, insufficient room
    /// and an unavailable/stale comparison without creating a lease.
    pub fn preparation_status_for_report(
        &self,
        key: &crate::control_sync::SyncKey,
        sequence: u64,
        now: Instant,
    ) -> Option<crate::control_wire::PreparationStatus> {
        use crate::control_wire::*;

        let upload = self.uploads.get(key)?;

        if upload.last_report_sequence != sequence
            || !Self::comparison_current(upload, now)
        {
            return None;
        }

        let plan = upload.reconciliation.as_ref()?;

        let result = PreparationStatus {
            desired: u32::try_from(plan.desired).ok()?,
            missing: u32::try_from(plan.missing.len()).ok()?,
            copyable: u32::try_from(plan.copyable.len()).ok()?,
            room_blocks: upload.capacity
                .and_then(|capacity| capacity.1)
                .unwrap_or(UNKNOWN_U32),
        };

        result.valid().then_some(result)
    }

    fn desired_summary(&self, now: Instant) -> serde_json::Value {
        let Some((key, upload)) = self.uploads.iter()
            .filter(|(_, upload)| upload.committed)
            .max_by_key(|(_, upload)| upload.touched)
        else {
            return serde_json::json!({
                "available": false,
                "reason": "waiting_for_complete_inventory"
            });
        };

        let fresh = Self::comparison_current(upload, now);
        let plan = upload.reconciliation.as_ref();

        let shrink = plan
            .filter(|_| fresh)
            .and_then(|p| p.shrink_preview.as_ref())
            .filter(|p| Some(p.state) == upload.shrink_basis)
            .map(|p| {
                serde_json::json!({
                    "reason": p.reason,
                    "requested_blocks": p.requested_blocks,
                    "candidate_blocks": p.candidate_slots.len(),
                    "base_blocks": upload.total,
                    "resident_after_preview": upload.total
                        .saturating_sub(p.candidate_slots.len() as u32),
                    "inventory_epoch": upload.epoch.to_string(),
                    "heartbeat_sequence":
                        upload.last_report_sequence.to_string(),
                    "free_bytes": p.state.free_bytes,
                    "target_mib": p.state.target_mib,
                    "execution_enabled": false
                })
            });

        serde_json::json!({
            "available": plan.is_some(),
            "fresh": fresh,
            "title_id": upload.resolved.id.title_id,
            "revision": upload.resolved.id.revision,
            "session": key.session.session.to_string(),
            "inventory_epoch": upload.epoch.to_string(),
            "desired_blocks": plan.map(|p| p.desired),
            "resident_desired_blocks": plan.map(|p| p.resident),
            "missing_blocks": plan.map(|p| p.missing.len()),
            "observed_outside_desired": plan.map(|p| p.outside_desired),
            "copy_candidates": plan.filter(|_| fresh)
                .map(|p| p.copyable.len()),
            "target_mib": upload.capacity.and_then(|capacity| capacity.0),
            "copy_room_blocks": upload.capacity.and_then(|capacity| capacity.1),
            "error": upload.plan_error,
            "execution_enabled": false,
            "eviction_enabled": false,
            "shrink_preview": shrink,
            "persistent_learning_preserved": true,
            "preserve_selected_blocks": true
        })
    }

    pub fn summary(&self) -> serde_json::Value {
        let now = Instant::now();

        let pending = self.uploads.values()
            .filter(|upload| {
                !upload.committed
                    && now.saturating_duration_since(upload.touched)
                        < INVENTORY_TTL
            })
            .count();

        serde_json::json!({
            "available": true,
            "pending_uploads": pending,
            "last_observed": self.latest,
            "live_residency_authority": false,
            "desired_map_enabled": true,
            "reserved_offline_shrink_enabled": true,
            "last_shrink_reservation": self.last_shrink,
            "desired_map": self.desired_summary(now)
        })
    }
}

impl Drop for PersistentLearning {
    fn drop(&mut self) {
        if let Err(e) = self.flush() {
            eprintln!("Persistent learning shutdown flush: {e}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{Config, Root};
    use crate::telemetry_decode::Event;

    static NEXT: AtomicU64 = AtomicU64::new(0);

    struct Fixture {
        root: PathBuf,
        catalogue: Arc<Catalogue>,
        batch: Batch,
    }

    impl Fixture {
        fn new() -> Self {
            let root = std::env::temp_dir().join(format!(
                "monkey-persistent-learning-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));

            let game = root.join("source/Game");

            fs::create_dir_all(game.join("sce_sys")).unwrap();

            fs::write(game.join("eboot.bin"), b"fixture").unwrap();

            fs::write(
                game.join("sce_sys/param.json"),
                br#"{"titleId":"PPSA12345","contentVersion":"01.000.000"}"#,
            ).unwrap();

            let archive = [7u8; 16];

            let mut index = vec![0u8; 177];

            index[..8].copy_from_slice(b"AMPRZPK1");
            index[8..12].copy_from_slice(&1u32.to_le_bytes());
            index[12..16].copy_from_slice(&128u32.to_le_bytes());
            index[16] = 18;
            index[17] = 22;
            index[20..24].copy_from_slice(&1u32.to_le_bytes());
            index[24..40].copy_from_slice(&archive);

            for (at, v) in [
                (40, 1u64),
                (48, 1),
                (56, 128),
                (64, 160),
                (72, 168),
                (80, 176),
                (88, 1),
            ] {
                index[at..at + 8].copy_from_slice(&v.to_le_bytes());
            }

            index[168..176].copy_from_slice(
                &(1024u64 * 1024).to_le_bytes()
            );

            let header_crc = crc32(&index[..128]);
            let payload_crc = crc32(&index[128..]);

            index[112..116].copy_from_slice(&payload_crc.to_le_bytes());
            index[116..120].copy_from_slice(&header_crc.to_le_bytes());

            fs::write(game.join("ampr_zstd.index"), index).unwrap();

            File::create(game.join("ampr_zstd-000.pak"))
                .unwrap()
                .set_len(1024 * 1024)
                .unwrap();

            let mut cfg = Config::default();

            cfg.roots = vec![Root {
                path: root.join("source").display().to_string(),
                alias: "LIB".into(),
            }];

            let catalogue = Arc::new(Catalogue::scan(&cfg).unwrap());

            let batch = Batch {
                archive,
                root: b"LIB/Game".to_vec(),
                session: 11,
                dropped: 0,
                volumes: BTreeMap::from([
                    (1, b"ampr_zstd-000.pak".to_vec())
                ]),
                events: vec![Event {
                    end_us: 1000,
                    offset: 0,
                    length: BLOCK_BYTES as u32,
                    latency_us: 200,
                    volume: 1,
                    source: Source::Usb,
                    ok: true,
                    timing: None,
                }],
                meter: None,
                data_wait: None,
            };

            Self { root, catalogue, batch }
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.root);
        }
    }

    #[test]
    fn new_session_loads_persisted_history_once_without_deleting_it() {
        let fixture = Fixture::new();
        let base = fixture.root.join("learning");

        let mut first = fixture.batch.clone();
        let repeated = first.events[0].clone();
        first.events.push(repeated);

        {
            let mut store = PersistentLearning::new(base.clone());

            store.observe(
                Arc::clone(&fixture.catalogue),
                TelemetryMode::DeepLearn,
                &first,
            ).unwrap();

            let (_, initial) = store.take_history_update().unwrap();
            assert_eq!(initial.unwrap().total_hot, 0);

            store.flush().unwrap();
        }

        let mut next = fixture.batch.clone();
        next.session = 12;
        next.events.clear();

        let mut store = PersistentLearning::new(base.clone());

        store.observe(
            Arc::clone(&fixture.catalogue),
            TelemetryMode::Learn,
            &next,
        ).unwrap();

        let (key, history) = store.take_history_update().unwrap();

        assert_eq!(key.session, 12);

        let history = history.unwrap();

        assert_eq!(history.title_id, "PPSA12345");
        assert_eq!(history.total_hot, 1);

        let block = Block {
            volume: b"ampr_zstd-000.pak".to_vec(),
            block: 0,
        };

        assert_eq!(history.rows[&block].hits, 2);

        store.observe(
            Arc::clone(&fixture.catalogue),
            TelemetryMode::Learn,
            &next,
        ).unwrap();

        assert!(store.take_history_update().is_none());

        // The disk source survives loading without any modification.
        let id = resolve(&fixture.catalogue, &next).unwrap().id;
        let shard = ShardKey { id, volume: 0, shard: 0 };

        assert_eq!(read_shard(&shard.path(&base)).unwrap()[&0][0], 2);
    }

    #[test]
    fn foreign_identity_clears_previous_history_authority() {
        let fixture = Fixture::new();
        let base = fixture.root.join("learning");

        let mut store = PersistentLearning::new(base);
        let mut batch = fixture.batch.clone();

        store.observe(
            Arc::clone(&fixture.catalogue),
            TelemetryMode::Learn,
            &batch,
        ).unwrap();

        assert!(store.take_history_update().unwrap().1.is_some());

        batch.archive = [9; 16];

        assert!(store.observe(
            Arc::clone(&fixture.catalogue),
            TelemetryMode::Learn,
            &batch,
        ).is_err());

        let (key, history) = store.take_history_update().unwrap();

        assert_eq!(key.archive, [9; 16]);
        assert!(history.is_none());
    }

    #[test]
    fn persistent_history_resumes_after_restart_and_new_session() {
        let fixture = Fixture::new();
        let base = fixture.root.join("learning");

        let id = resolve(&fixture.catalogue, &fixture.batch).unwrap().id;

        assert_eq!(id.title_id, "PPSA12345");

        {
            let mut store = PersistentLearning::new(base.clone());

            store.observe(
                Arc::clone(&fixture.catalogue),
                TelemetryMode::DeepLearn,
                &fixture.batch,
            ).unwrap();

            store.flush().unwrap();
        }

        let mut next = fixture.batch.clone();
        next.session = 12;
        next.events[0].source = Source::Ssd;

        {
            let mut store = PersistentLearning::new(base.clone());

            store.observe(
                Arc::clone(&fixture.catalogue),
                TelemetryMode::DeepLearn,
                &next,
            ).unwrap();

            store.flush().unwrap();
        }

        let key = ShardKey {
            id,
            volume: 0,
            shard: 0,
        };

        let rows = read_shard(&key.path(&base)).unwrap();

        assert_eq!(rows[&0][0], 2);
        assert_eq!(rows[&0][1], 2 * BLOCK_BYTES);
        assert_eq!(rows[&0][3], 1);
        assert_eq!(rows[&0][4], 1);
        assert_eq!(rows[&0][5], 2);
        assert_eq!(rows[&0][6], 400);
        assert_eq!(rows[&0][8], 0);
    }


    #[test]
    fn inventory_dispatch_publishes_only_complete_verified_title() {
        use crate::control_dispatch::ControlDispatcher;
        use crate::control_wire::{
            InventoryPage, SyncRequest, MAX_BODY,
            OP_CONTROL_SYNC, OP_SSD_INVENTORY,
        };
        use crate::protocol::{
            Request, STATUS_OK, STATUS_INVALID,
        };
        use std::sync::Mutex;

        let fixture = Fixture::new();
        let base = fixture.root.join("learning");

        let storage = Arc::new(Mutex::new(
            InventoryStore::new(base.clone())
        ));

        let catalogue = Arc::clone(&fixture.catalogue);
        let (tx, _rx) = crate::telemetry_queue::channel(4);

        let dispatcher = ControlDispatcher::new(tx)
            .with_ssd_inventory(
                Arc::clone(&storage),
                move || Arc::clone(&catalogue),
            );

        let peer: std::net::IpAddr = "127.0.0.1".parse().unwrap();
        let other: std::net::IpAddr = "127.0.0.2".parse().unwrap();

        let request = |op, payload: Vec<u8>| Request {
            op,
            id: 1,
            offset: 0,
            length: 0,
            payload,
        };

        let mut status = SyncRequest {
            archive: fixture.batch.archive,
            session: fixture.batch.session,
            sequence: 1,
            ack_id: 0,
            ack_state: 0,
            active_mode: 2,
            usb_state: 2,
            learning_mode: 1,
            used_blocks: 2,
            min_mib: 64,
            target_mib: 64,
            max_mib: 128,
            free_bytes: 1024 * 1024 * 1024,
            build_done: 0,
            build_total: 0,
            root: &fixture.batch.root,
        };

        let mut a = [0u8; 16];
        a[8..12].copy_from_slice(&(BLOCK_BYTES as u32).to_le_bytes());

        let mut b = a;
        b[4..8].copy_from_slice(&1u32.to_le_bytes());

        let first = InventoryPage {
            archive: fixture.batch.archive,
            session: fixture.batch.session,
            sequence: 1,
            epoch: 1,
            total: 2,
            start: 0,
            records: &a,
        };

        let encode_page = |page: &InventoryPage<'_>| {
            let mut body = [0; MAX_BODY];
            let n = page.encode(&mut body).unwrap();
            body[..n].to_vec()
        };

        assert_eq!(
            dispatcher.execute_from(
                request(OP_SSD_INVENTORY, encode_page(&first)),
                peer,
            ).status,
            STATUS_INVALID
        );

        let mut body = [0; MAX_BODY];
        let n = status.encode(&mut body).unwrap();

        assert_eq!(
            dispatcher.execute_from(
                request(OP_CONTROL_SYNC, body[..n].to_vec()),
                peer,
            ).status,
            STATUS_OK
        );

        let id = resolve(&fixture.catalogue, &fixture.batch).unwrap().id;
        let path = InventoryStore::observed_path(&base, &id, peer);

        assert_eq!(
            dispatcher.execute_from(
                request(OP_SSD_INVENTORY, encode_page(&first)),
                other,
            ).status,
            STATUS_INVALID
        );

        let reply = dispatcher.execute_from(
            request(OP_SSD_INVENTORY, encode_page(&first)),
            peer,
        );

        assert_eq!(reply.status, STATUS_OK);
        assert_eq!(reply.body, 1u32.to_be_bytes());
        assert!(!path.exists());

        // Repeated first page is idempotent.
        assert_eq!(
            dispatcher.execute_from(
                request(OP_SSD_INVENTORY, encode_page(&first)),
                peer,
            ).status,
            STATUS_OK
        );

        let mut second = InventoryPage {
            start: 1,
            ..first
        };

        // Duplicate block in another slot must not be stored.
        assert_eq!(
            dispatcher.execute_from(
                request(OP_SSD_INVENTORY, encode_page(&second)),
                peer,
            ).status,
            STATUS_INVALID
        );

        assert!(!path.exists());

        second.records = &b;

        let reply = dispatcher.execute_from(
            request(OP_SSD_INVENTORY, encode_page(&second)),
            peer,
        );

        assert_eq!(reply.status, STATUS_OK);
        assert_eq!(reply.body, 2u32.to_be_bytes());

        let saved = fs::read(&path).unwrap();

        assert_eq!(&saved[..8], b"MSSDM001");

        let end = saved.len() - 32;

        assert_eq!(
            Sha256::digest(&saved[..end]).as_slice(),
            &saved[end..]
        );

        assert_eq!(
            storage.lock().unwrap().summary()["last_observed"]["published_blocks"],
            2
        );

        // A replacement session starts another snapshot. The previous
        // complete file survives until that snapshot is also complete.
        drop(dispatcher);

        let restarted = Arc::new(Mutex::new(
            InventoryStore::new(base.clone())
        ));

        let catalogue = Arc::clone(&fixture.catalogue);
        let (tx, _rx) = crate::telemetry_queue::channel(4);

        let dispatcher = ControlDispatcher::new(tx)
            .with_ssd_inventory(
                Arc::clone(&restarted),
                move || Arc::clone(&catalogue),
            );

        status.session += 1;

        let n = status.encode(&mut body).unwrap();

        assert_eq!(
            dispatcher.execute_from(
                request(OP_CONTROL_SYNC, body[..n].to_vec()),
                peer,
            ).status,
            STATUS_OK
        );

        let next = InventoryPage {
            session: status.session,
            ..first
        };

        assert_eq!(
            dispatcher.execute_from(
                request(OP_SSD_INVENTORY, encode_page(&next)),
                peer,
            ).status,
            STATUS_OK
        );

        assert_eq!(fs::read(&path).unwrap(), saved);

        assert!(
            restarted.lock().unwrap().summary()["last_observed"].is_null()
        );
    }

    #[test]
    fn inventory_empty_snapshot_is_persistent() {
        use crate::control_sync::SyncKey;
        use crate::control_wire::InventoryPage;

        let fixture = Fixture::new();
        let base = fixture.root.join("learning");

        let mut store = InventoryStore::new(base.clone());

        let key = SyncKey {
            peer: "127.0.0.1".parse().unwrap(),
            session: SessionKey {
                archive: fixture.batch.archive,
                root: fixture.batch.root.clone(),
                session: fixture.batch.session,
            },
        };

        let page = InventoryPage {
            archive: fixture.batch.archive,
            session: fixture.batch.session,
            sequence: 1,
            epoch: 1,
            total: 0,
            start: 0,
            records: &[],
        };

        assert_eq!(
            store.accept(
                &fixture.catalogue,
                &key,
                &page,
                Instant::now(),
            ).unwrap(),
            0
        );

        let id = resolve(&fixture.catalogue, &fixture.batch).unwrap().id;
        let path = InventoryStore::observed_path(&base, &id, key.peer);

        let saved = fs::read(&path).unwrap();

        assert_eq!(saved.len(), 8 + 16 + 64 + 8 + 8 + 4 + 32);
        assert_eq!(store.summary()["last_observed"]["published_blocks"], 0);
        assert_eq!(store.summary()["live_residency_authority"], false);
    }


    fn shrink_test_records(count: u32) -> Vec<u8> {
        let mut result = Vec::new();

        for block in 0..count {
            let mut row = [0u8; 16];

            row[4..8].copy_from_slice(&block.to_le_bytes());
            row[8..12].copy_from_slice(
                &(BLOCK_BYTES as u32).to_le_bytes()
            );

            result.extend_from_slice(&row);
        }

        result
    }

    fn shrink_test_state() -> crate::ssd_planner::ConsoleState {
        crate::ssd_planner::ConsoleState {
            used_blocks: Some(8),
            min_mib: Some(0),
            target_mib: Some(2),
            max_mib: Some(8),
            free_bytes: Some(
                crate::ssd_planner::FREE_RESERVE_BYTES
            ),
            usb_state: crate::control_wire::USB_PREPARATION,
            learning_mode: 0,
        }
    }

    #[test]
    fn shrink_preview_protects_desired_capacity_prefix() {
        let records = shrink_test_records(8);

        let desired = vec![
            (0, 6), (0, 3), (0, 4), (0, 1), (0, 2), (0, 7),
        ];

        let original = desired.clone();

        let mut state = shrink_test_state();
        state.target_mib = Some(1);

        let plan = preview_shrink(
            &desired, &records, state,
        ).unwrap();

        assert_eq!(plan.reason, "configured_capacity");
        assert_eq!(plan.requested_blocks, 4);
        assert_eq!(plan.candidate_slots, vec![7, 5, 2, 0]);

        assert_eq!(desired, original);
        assert_eq!(records, shrink_test_records(8));
    }

    #[test]
    fn shrink_preview_pressure_preserves_all_desired_rows() {
        let records = shrink_test_records(8);

        let desired = vec![
            (0, 6), (0, 3), (0, 4), (0, 1), (0, 2), (0, 7),
        ];

        let mut state = shrink_test_state();

        state.free_bytes = Some(
            crate::ssd_planner::FREE_RESERVE_BYTES
                - 2 * BLOCK_BYTES
        );

        let plan = preview_shrink(
            &desired, &records, state,
        ).unwrap();

        assert_eq!(plan.reason, "filesystem_reserve");
        assert_eq!(plan.requested_blocks, 2);
        assert_eq!(plan.candidate_slots, vec![5, 0]);

        let all_desired: Vec<_> =
            (0..8).map(|block| (0, block)).collect();

        let protected = preview_shrink(
            &all_desired, &records, state,
        ).unwrap();

        assert!(protected.candidate_slots.is_empty());
    }

    #[test]
    fn shrink_preview_refuses_unknown_and_invalid_capacity() {
        let records = shrink_test_records(8);
        let desired = vec![(0, 1)];

        let mut state = shrink_test_state();

        // No real capacity pressure.
        assert!(preview_shrink(
            &desired, &records, state,
        ).is_none());

        state.target_mib = Some(1);
        state.free_bytes = None;

        assert!(preview_shrink(
            &desired, &records, state,
        ).is_none());

        state.free_bytes = Some(0);

        assert!(preview_shrink(
            &desired, &records[..16], state,
        ).is_none());

        assert!(preview_shrink(
            &[], &records, state,
        ).is_none());

        state.min_mib = Some(2);

        assert!(preview_shrink(
            &desired, &records, state,
        ).is_none());

        state.target_mib = Some(2);

        // Physical occupancy already equals the configured minimum.
        assert!(preview_shrink(
            &desired, &records, state,
        ).is_none());
    }

    #[test]
    fn eviction_guard_protects_recent_and_repeated_usage() {
        let fixture = Fixture::new();
        let base = fixture.root.join("learning");

        let resolved = resolve(
            &fixture.catalogue, &fixture.batch,
        ).unwrap();

        let key = ShardKey {
            id: resolved.id.clone(),
            volume: 0,
            shard: 0,
        };

        let mut stats = [0; COUNTERS];
        stats[0] = MIN_HITS;

        let mut rows = BTreeMap::from([(0, stats)]);

        write_shard(&key.path(&base), &rows).unwrap();

        assert!(
            historically_protected(&base, &resolved, (0, 0)).unwrap()
        );

        // A successful use with unknown time cannot be declared old.
        rows.get_mut(&0).unwrap()[0] = 1;

        write_shard(&key.path(&base), &rows).unwrap();

        assert!(
            historically_protected(&base, &resolved, (0, 0)).unwrap()
        );

        assert!(
            !historically_protected(&base, &resolved, (0, 1)).unwrap()
        );
    }

    #[test]
    fn shrink_dispatch_persists_guard_before_authorization() {
        use crate::control_sync::SyncKey;
        use crate::control_wire::*;
        use crate::control_dispatch::ControlDispatcher;
        use crate::live_telemetry::LiveTelemetry;
        use crate::protocol::{Request, STATUS_OK, STATUS_INVALID};
        use std::sync::Mutex;

        let fixture = Fixture::new();
        let base = fixture.root.join("learning");

        let resolved = resolve(
            &fixture.catalogue, &fixture.batch,
        ).unwrap();

        write_desired(
            &base, &resolved, &[(0, 1), (0, 2)],
        ).unwrap();

        let desired_path = desired_path(&base, &resolved.id);
        let original_desired = fs::read(&desired_path).unwrap();

        let store = Arc::new(Mutex::new(
            InventoryStore::new(base.clone())
        ));

        let engine = Arc::new(Mutex::new(
            LiveTelemetry::new(TelemetryMode::Off)
        ));

        let catalogue = Arc::clone(&fixture.catalogue);
        let (tx, _rx) = crate::telemetry_queue::channel(4);

        let dispatcher = ControlDispatcher::new(tx)
            .with_ssd_planner(engine)
            .with_ssd_inventory(
                Arc::clone(&store),
                move || Arc::clone(&catalogue),
            );

        let peer = "127.0.0.1".parse().unwrap();

        let request = |op, payload: Vec<u8>| Request {
            op,
            id: 1,
            offset: 0,
            length: 0,
            payload,
        };

        let mut report = SyncRequest {
            archive: fixture.batch.archive,
            session: fixture.batch.session,
            sequence: 1,
            ack_id: 0,
            ack_state: ACK_NONE,
            active_mode: MODE_PREPARATION,
            usb_state: USB_PREPARATION,
            learning_mode: 0,
            used_blocks: 1,
            min_mib: 0,
            target_mib: 1,
            max_mib: 8,
            free_bytes:
                crate::ssd_planner::FREE_RESERVE_BYTES - 1,
            build_done: 0,
            build_total: 0,
            root: &fixture.batch.root,
        };

        let heartbeat = |r: &SyncRequest<'_>| {
            let mut body = [0; MAX_BODY];
            let n = r.encode(&mut body).unwrap();

            dispatcher.execute_from(
                request(OP_CONTROL_SYNC, body[..n].to_vec()),
                peer,
            )
        };

        assert_eq!(heartbeat(&report).status, STATUS_OK);

        let records = shrink_test_records(1);

        let page = InventoryPage {
            archive: report.archive,
            session: report.session,
            sequence: 1,
            epoch: 1,
            total: 1,
            start: 0,
            records: &records,
        };

        let mut body = [0; MAX_BODY];
        let n = page.encode(&mut body).unwrap();

        assert_eq!(
            dispatcher.execute_from(
                request(OP_SSD_INVENTORY, body[..n].to_vec()),
                peer,
            ).status,
            STATUS_OK,
        );

        report.sequence = 2;

        assert_eq!(heartbeat(&report).status, STATUS_OK);

        let grant_request = BuildRequest {
            archive: report.archive,
            session: report.session,
            sequence: report.sequence,
            action: BUILD_SHRINK,
            ticket: 0,
            start: 0,
        };

        let encoded = grant_request.encode().unwrap();

        let reply = dispatcher.execute_from(
            request(OP_SSD_BUILD, encoded.to_vec()),
            peer,
        );

        assert_eq!(reply.status, STATUS_OK);

        let grant = decode_shrink_grant(&reply.body).unwrap();

        assert_eq!(grant.base_used, 1);
        assert_eq!(grant.rows.len(), SHRINK_ROW_BYTES);
        assert_eq!(
            decode_shrink_row(grant.rows).unwrap().0, 0
        );

        assert_eq!(
            read_evictions(&base, &resolved).unwrap().get(&(0, 0)),
            Some(&0),
        );

        assert_eq!(
            dispatcher.execute_from(
                request(OP_SSD_BUILD, encoded.to_vec()),
                peer,
            ).status,
            STATUS_INVALID,
        );

        // Restart the inventory store. Protection must survive.
        let mut restarted = InventoryStore::new(base.clone());

        let key = SyncKey::from_request(peer, &report);
        let now = Instant::now();

        let absent = InventoryPage {
            archive: page.archive,
            session: page.session,
            sequence: 3,
            epoch: 3,
            total: 0,
            start: 0,
            records: &[],
        };

        restarted.accept(
            &fixture.catalogue, &key, &absent, now,
        ).unwrap();

        assert_eq!(
            read_evictions(&base, &resolved).unwrap().get(&(0, 0)),
            Some(&1),
        );

        let returned = InventoryPage {
            archive: page.archive,
            session: page.session,
            sequence: 4,
            epoch: 4,
            total: 1,
            start: 0,
            records: &records,
        };

        restarted.accept(
            &fixture.catalogue, &key, &returned, now,
        ).unwrap();

        assert_eq!(
            read_evictions(&base, &resolved).unwrap().get(&(0, 0)),
            Some(&2),
        );

        report.sequence = 5;

        assert!(restarted.reconcile_due(&key, &report, now));

        restarted.reconcile(
            &fixture.catalogue, &key, &report, None,
        ).unwrap();

        let reservation = restarted.reserve_shrink_for_report(
            &fixture.catalogue,
            &key,
            report.sequence,
            now,
            now + Duration::from_secs(4),
        ).unwrap();

        assert!(reservation.rows.is_empty());

        assert_eq!(
            fs::read(&desired_path).unwrap(), original_desired,
        );
    }

    #[test]
    fn shrink_preview_requires_current_idle_inventory() {
        use crate::control_sync::SyncKey;
        use crate::control_wire::*;

        let fixture = Fixture::new();
        let base = fixture.root.join("learning");

        let resolved = resolve(
            &fixture.catalogue, &fixture.batch,
        ).unwrap();

        write_desired(
            &base, &resolved, &[(0, 1), (0, 2)],
        ).unwrap();

        let path = desired_path(&base, &resolved.id);
        let original = fs::read(&path).unwrap();

        let key = SyncKey {
            peer: "127.0.0.1".parse().unwrap(),
            session: SessionKey {
                archive: fixture.batch.archive,
                root: fixture.batch.root.clone(),
                session: fixture.batch.session,
            },
        };

        let records = shrink_test_records(1);

        let page = InventoryPage {
            archive: fixture.batch.archive,
            session: fixture.batch.session,
            sequence: 1,
            epoch: 1,
            total: 1,
            start: 0,
            records: &records,
        };

        let mut report = SyncRequest {
            archive: page.archive,
            session: page.session,
            sequence: 2,
            ack_id: 0,
            ack_state: ACK_NONE,
            active_mode: MODE_PREPARATION,
            usb_state: USB_PREPARATION,
            learning_mode: 0,
            used_blocks: 1,
            min_mib: 0,
            target_mib: 1,
            max_mib: 8,
            free_bytes:
                crate::ssd_planner::FREE_RESERVE_BYTES - 1,
            build_done: 0,
            build_total: 0,
            root: &fixture.batch.root,
        };

        let now = Instant::now();
        let mut store = InventoryStore::new(base);

        store.accept(
            &fixture.catalogue, &key, &page, now,
        ).unwrap();

        assert!(store.reconcile_due(&key, &report, now));

        store.reconcile(
            &fixture.catalogue, &key, &report, None,
        ).unwrap();

        let summary = store.summary();

        assert_eq!(
            summary["desired_map"]["shrink_preview"]["candidate_blocks"],
            1
        );

        assert_eq!(
            summary["desired_map"]["eviction_enabled"], false
        );

        // A changed free-space measurement invalidates the preview
        // even if the derived copy room is still zero.
        report.sequence += 1;
        report.free_bytes -= 1;

        assert!(!store.reconcile_due(
            &key, &report, now + Duration::from_secs(1),
        ));

        assert!(
            store.summary()["desired_map"]["shrink_preview"].is_null()
        );

        // Refresh under a new verified measurement.
        report.sequence += 1;

        let later = now + Duration::from_secs(11);

        assert!(store.reconcile_due(&key, &report, later));

        store.reconcile(
            &fixture.catalogue, &key, &report, None,
        ).unwrap();

        assert!(
            store.summary()["desired_map"]["shrink_preview"].is_object()
        );

        // A gameplay heartbeat cannot retain shrink authority.
        report.sequence += 1;
        report.active_mode = 2;
        report.usb_state = 2;
        report.learning_mode = 1;

        store.reconcile_due(
            &key, &report, later + Duration::from_secs(1),
        );

        assert!(
            store.summary()["desired_map"]["shrink_preview"].is_null()
        );

        assert_eq!(fs::read(&path).unwrap(), original);
    }

    #[test]
    fn desired_map_survives_restart_and_smaller_capacity() {
        use crate::control_sync::SyncKey;
        use crate::control_wire::{
            InventoryPage, SyncRequest, UNKNOWN_U64,
        };

        let fixture = Fixture::new();
        let base = fixture.root.join("learning");

        let resolved = resolve(
            &fixture.catalogue, &fixture.batch,
        ).unwrap();

        let path = desired_path(&base, &resolved.id);

        let key = SyncKey {
            peer: "127.0.0.1".parse().unwrap(),
            session: SessionKey {
                archive: fixture.batch.archive,
                root: fixture.batch.root.clone(),
                session: fixture.batch.session,
            },
        };

        let mut row = [0u8; 16];

        row[8..12].copy_from_slice(
            &(BLOCK_BYTES as u32).to_le_bytes()
        );

        let page = InventoryPage {
            archive: fixture.batch.archive,
            session: fixture.batch.session,
            sequence: 1,
            epoch: 1,
            total: 1,
            start: 0,
            records: &row,
        };

        let candidate = |block| Block {
            volume: b"ampr_zstd-000.pak".to_vec(),
            block,
        };

        let evidence = DesiredEvidence {
            title_id: resolved.id.title_id.clone(),
            revision: resolved.id.revision.clone(),
            candidates: vec![
                candidate(0),
                candidate(1),
                candidate(2),
            ],
        };

        let mut report = SyncRequest {
            archive: page.archive,
            session: page.session,
            sequence: 2,
            ack_id: 0,
            ack_state: 0,
            active_mode: 2,
            usb_state: 2,
            learning_mode: 1,
            used_blocks: 1,
            min_mib: 0,
            target_mib: 64,
            max_mib: 128,
            free_bytes: 1024 * 1024 * 1024,
            build_done: 0,
            build_total: 0,
            root: &fixture.batch.root,
        };

        let now = Instant::now();

        {
            let mut store = InventoryStore::new(base.clone());

            store.accept(
                &fixture.catalogue,
                &key,
                &page,
                now,
            ).unwrap();

            assert!(store.reconcile_due(&key, &report, now));

            store.reconcile(
                &fixture.catalogue,
                &key,
                &report,
                Some(&evidence),
            ).unwrap();

            let copy = store.preparation_copy_list(&key, now).unwrap();

            assert_eq!(copy, vec![candidate(1), candidate(2)]);

            let summary = store.summary();

            assert_eq!(summary["desired_map"]["desired_blocks"], 3);
            assert_eq!(summary["desired_map"]["resident_desired_blocks"], 1);
            assert_eq!(summary["desired_map"]["missing_blocks"], 2);
            assert_eq!(summary["desired_map"]["eviction_enabled"], false);
        }

        let original = fs::read(&path).unwrap();

        // Simulate server restart. No live learning/history is supplied.
        let mut store = InventoryStore::new(base.clone());

        store.accept(
            &fixture.catalogue,
            &key,
            &page,
            now,
        ).unwrap();

        report.target_mib = 0;
        report.learning_mode = 0;

        assert!(store.reconcile_due(&key, &report, now));

        store.reconcile(
            &fixture.catalogue,
            &key,
            &report,
            None,
        ).unwrap();

        assert_eq!(fs::read(&path).unwrap(), original);
        assert!(store.preparation_copy_list(&key, now).unwrap().is_empty());

        let summary = store.summary();

        assert_eq!(summary["desired_map"]["desired_blocks"], 3);
        assert_eq!(summary["desired_map"]["missing_blocks"], 2);

        // Unknown free bytes preserve the map but never invent write room.
        report.sequence += 1;
        report.target_mib = 64;
        report.free_bytes = UNKNOWN_U64;

        let later = now + Duration::from_secs(11);

        assert!(store.reconcile_due(&key, &report, later));

        store.reconcile(
            &fixture.catalogue,
            &key,
            &report,
            None,
        ).unwrap();

        assert_eq!(fs::read(&path).unwrap(), original);
        assert!(store.preparation_copy_list(&key, later).unwrap().is_empty());
        assert!(
            store.summary()["desired_map"]["copy_room_blocks"].is_null()
        );

        // A changed physical count invalidates the previous comparison.
        report.sequence += 1;
        report.used_blocks = 2;

        assert!(!store.reconcile_due(
            &key,
            &report,
            later + Duration::from_secs(1),
        ));

        assert!(store.preparation_copy_list(&key, later).is_none());
    }

    #[test]
    fn desired_map_is_identity_scoped_and_corruption_is_preserved() {
        let fixture = Fixture::new();
        let base = fixture.root.join("learning");

        let resolved = resolve(
            &fixture.catalogue, &fixture.batch,
        ).unwrap();

        let state = crate::ssd_planner::ConsoleState {
            used_blocks: Some(0),
            min_mib: Some(64),
            target_mib: Some(64),
            max_mib: Some(128),
            free_bytes: Some(1024 * 1024 * 1024),
            usb_state: 2,
            learning_mode: 1,
        };

        let mut evidence = DesiredEvidence {
            title_id: "PPSA99999".into(),
            revision: resolved.id.revision.clone(),
            candidates: vec![Block {
                volume: b"ampr_zstd-000.pak".to_vec(),
                block: 1,
            }],
        };

        let observed = BTreeSet::new();

        assert!(
            reconcile_desired(
                &base,
                &resolved,
                &observed,
                state,
                Some(&evidence),
                None,
            ).unwrap().is_none()
        );

        let path = desired_path(&base, &resolved.id);

        assert!(!path.exists());

        evidence.title_id = resolved.id.title_id.clone();

        let plan = reconcile_desired(
            &base,
            &resolved,
            &observed,
            state,
            Some(&evidence),
            None,
        ).unwrap().unwrap();

        assert_eq!(plan.desired, 1);
        assert_eq!(plan.copyable, vec![(0, 1)]);

        // A reordered ranking may append, but never reorder old choices.
        evidence.candidates.insert(0, Block {
            volume: b"ampr_zstd-000.pak".to_vec(),
            block: 2,
        });

        reconcile_desired(
            &base,
            &resolved,
            &observed,
            state,
            Some(&evidence),
            None,
        ).unwrap();

        assert_eq!(
            read_desired(&base, &resolved).unwrap().unwrap(),
            vec![(0, 1), (0, 2)]
        );

        fs::write(&path, b"CORRUPTED").unwrap();

        assert!(
            reconcile_desired(
                &base,
                &resolved,
                &observed,
                state,
                Some(&evidence),
                None,
            ).is_err()
        );

        assert_eq!(fs::read(&path).unwrap(), b"CORRUPTED");
    }

    #[test]
    fn desired_map_excludes_resident_blocks_and_bounds_copy_room() {
        let fixture = Fixture::new();
        let base = fixture.root.join("learning");

        let resolved = resolve(
            &fixture.catalogue, &fixture.batch,
        ).unwrap();

        let evidence = DesiredEvidence {
            title_id: resolved.id.title_id.clone(),
            revision: resolved.id.revision.clone(),
            candidates: (0..4).map(|block| Block {
                volume: b"ampr_zstd-000.pak".to_vec(),
                block,
            }).collect(),
        };

        let state = crate::ssd_planner::ConsoleState {
            used_blocks: Some(1),
            min_mib: Some(0),
            target_mib: Some(1),
            max_mib: Some(4),
            free_bytes: Some(
                crate::ssd_planner::FREE_RESERVE_BYTES + BLOCK_BYTES
            ),
            usb_state: 2,
            learning_mode: 1,
        };

        let observed = BTreeSet::from([(0, 0)]);

        let result = reconcile_desired(
            &base,
            &resolved,
            &observed,
            state,
            Some(&evidence),
            None,
        ).unwrap().unwrap();

        assert_eq!(result.desired, 4);
        assert_eq!(result.resident, 1);
        assert_eq!(result.missing, vec![(0, 1), (0, 2), (0, 3)]);
        assert_eq!(result.copyable, vec![(0, 1)]);
    }


    #[test]
    fn prepared_build_dispatch_uses_only_missing_title_blocks() {
        use crate::control_wire::*;
        use crate::control_dispatch::ControlDispatcher;
        use crate::live_telemetry::LiveTelemetry;
        use crate::protocol::{Request, STATUS_OK, STATUS_INVALID};
        use std::sync::Mutex;

        let fixture = Fixture::new();
        let base = fixture.root.join("learning");

        let resolved = resolve(
            &fixture.catalogue, &fixture.batch,
        ).unwrap();

        write_desired(
            &base, &resolved, &[(0, 0), (0, 1), (0, 2)],
        ).unwrap();

        let store = Arc::new(Mutex::new(
            InventoryStore::new(base)
        ));

        let engine = Arc::new(Mutex::new(
            LiveTelemetry::new(TelemetryMode::Off)
        ));

        let catalogue = Arc::clone(&fixture.catalogue);

        let (tx, _rx) = crate::telemetry_queue::channel(4);

        let dispatcher = ControlDispatcher::new(tx)
            .with_ssd_planner(engine)
            .with_ssd_inventory(
                Arc::clone(&store),
                move || Arc::clone(&catalogue),
            );

        let peer = "127.0.0.1".parse().unwrap();

        let request = |op, payload: Vec<u8>| Request {
            op,
            id: 1,
            offset: 0,
            length: 0,
            payload,
        };

        let mut report = SyncRequest {
            archive: fixture.batch.archive,
            session: fixture.batch.session,
            sequence: 1,
            ack_id: 0,
            ack_state: 0,
            // Reservations are only available in the idle Manager.
            active_mode: MODE_PREPARATION,
            usb_state: USB_PREPARATION,
            learning_mode: 0,
            used_blocks: 1,
            min_mib: 64,
            target_mib: 64,
            max_mib: 128,
            free_bytes: 1024 * 1024 * 1024,
            build_done: 0,
            build_total: 0,
            root: &fixture.batch.root,
        };

        let heartbeat = |report: &SyncRequest<'_>| {
            let mut body = [0; MAX_BODY];

            let n = report.encode(&mut body).unwrap();

            dispatcher.execute_from(
                request(OP_CONTROL_SYNC, body[..n].to_vec()),
                peer,
            )
        };

        assert_eq!(heartbeat(&report).status, STATUS_OK);

        let mut build = BuildRequest {
            archive: report.archive,
            session: report.session,
            sequence: report.sequence,
            action: BUILD_BEGIN,
            ticket: 0,
            start: 0,
        };

        let exchange = |build: &BuildRequest| {
            dispatcher.execute_from(
                request(OP_SSD_BUILD, build.encode().unwrap().to_vec()),
                peer,
            )
        };

        // No fresh actual inventory, no reservation.
        assert_eq!(exchange(&build).status, STATUS_INVALID);

        let mut row = [0u8; 16];

        row[8..12].copy_from_slice(
            &(BLOCK_BYTES as u32).to_le_bytes()
        );

        let page = InventoryPage {
            archive: report.archive,
            session: report.session,
            sequence: 1,
            epoch: 1,
            total: 1,
            start: 0,
            records: &row,
        };

        let mut body = [0; MAX_BODY];
        let n = page.encode(&mut body).unwrap();

        assert_eq!(
            dispatcher.execute_from(
                request(OP_SSD_INVENTORY, body[..n].to_vec()),
                peer,
            ).status,
            STATUS_OK
        );

        report.sequence = 2;

        assert_eq!(heartbeat(&report).status, STATUS_OK);

        build.sequence = 2;

        let grant = exchange(&build);

        assert_eq!(grant.status, STATUS_OK);

        let grant = decode_build_reply(&grant.body).unwrap();

        assert_eq!(grant.total, 2);
        assert_eq!(grant.base_used, 1);

        build.ticket = grant.ticket;
        build.action = BUILD_PAGE;

        let reply = exchange(&build);

        assert_eq!(reply.status, STATUS_OK);

        let page = decode_build_reply(&reply.body).unwrap();

        let rows: Vec<_> = page.rows.chunks_exact(BUILD_ROW_BYTES)
            .map(|r| decode_build_row(r).unwrap())
            .collect();

        // Already resident block zero must not be recopied.
        assert_eq!(rows, vec![(0, 1), (0, 2)]);

        build.action = BUILD_CANCEL;

        assert_eq!(exchange(&build).status, STATUS_OK);
        assert_eq!(exchange(&build).status, STATUS_OK);

        build.action = BUILD_PAGE;

        assert_eq!(exchange(&build).status, STATUS_INVALID);

        // A replay of the original BEGIN cannot recreate the lease.
        build.action = BUILD_BEGIN;
        build.ticket = 0;

        assert_eq!(exchange(&build).status, STATUS_INVALID);
    }

    #[test]
    fn offline_preparation_dispatch_uses_persisted_history() {
        use crate::control_wire::*;
        use crate::control_dispatch::ControlDispatcher;
        use crate::live_telemetry::LiveTelemetry;
        use crate::protocol::{Request, STATUS_OK, STATUS_INVALID};
        use std::sync::Mutex;

        let fixture = Fixture::new();
        let base = fixture.root.join("learning");

        // Seed an earlier, independent learning session.
        let mut previous = fixture.batch.clone();
        let repeated = previous.events[0].clone();
        previous.events.push(repeated);

        {
            let mut learning = PersistentLearning::new(base.clone());

            learning.observe(
                Arc::clone(&fixture.catalogue),
                TelemetryMode::DeepLearn,
                &previous,
            ).unwrap();

            learning.flush().unwrap();
        }

        let resolved = resolve(
            &fixture.catalogue, &fixture.batch,
        ).unwrap();

        // Existing desired block one is already resident.
        // Historical block zero should be appended as missing.
        write_desired(&base, &resolved, &[(0, 1)]).unwrap();

        let store = Arc::new(Mutex::new(
            InventoryStore::new(base.clone())
        ));

        let engine = Arc::new(Mutex::new(
            LiveTelemetry::new(TelemetryMode::Off)
        ));

        let catalogue = Arc::clone(&fixture.catalogue);
        let (tx, _rx) = crate::telemetry_queue::channel(4);

        let dispatcher = ControlDispatcher::new(tx)
            .with_ssd_planner(engine)
            .with_ssd_inventory(
                Arc::clone(&store),
                move || Arc::clone(&catalogue),
            );

        let peer = "127.0.0.1".parse().unwrap();

        let request = |op, payload: Vec<u8>| Request {
            op,
            id: 1,
            offset: 0,
            length: 0,
            payload,
        };

        let mut report = SyncRequest {
            archive: fixture.batch.archive,
            session: 109,
            sequence: 1,
            ack_id: 0,
            ack_state: ACK_NONE,
            active_mode: MODE_PREPARATION,
            usb_state: USB_PREPARATION,
            learning_mode: 0,
            used_blocks: 1,
            min_mib: 64,
            target_mib: 64,
            max_mib: 128,
            free_bytes: 1024 * 1024 * 1024,
            build_done: 0,
            build_total: 0,
            root: &fixture.batch.root,
        };

        let heartbeat = |r: &SyncRequest<'_>| {
            let mut body = [0; MAX_BODY];
            let n = r.encode(&mut body).unwrap();

            dispatcher.execute_from(
                request(OP_CONTROL_SYNC, body[..n].to_vec()),
                peer,
            )
        };

        let exchange = |r: &BuildRequest| {
            dispatcher.execute_from(
                request(OP_SSD_BUILD, r.encode().unwrap().to_vec()),
                peer,
            )
        };

        let response = heartbeat(&report);

        assert_eq!(response.status, STATUS_OK);
        assert_eq!(
            decode_reply(&response.body).unwrap().command,
            CMD_NONE
        );

        let mut build = BuildRequest {
            archive: report.archive,
            session: report.session,
            sequence: 1,
            action: BUILD_INSPECT,
            ticket: 0,
            start: 0,
        };

        // No real inventory is available yet.
        assert_eq!(exchange(&build).status, STATUS_INVALID);

        let mut row = [0u8; 16];
        row[4..8].copy_from_slice(&1u32.to_le_bytes());
        row[8..12].copy_from_slice(
            &(BLOCK_BYTES as u32).to_le_bytes()
        );

        let page = InventoryPage {
            archive: report.archive,
            session: report.session,
            sequence: 1,
            epoch: 1,
            total: 1,
            start: 0,
            records: &row,
        };

        let mut body = [0; MAX_BODY];
        let n = page.encode(&mut body).unwrap();

        assert_eq!(
            dispatcher.execute_from(
                request(OP_SSD_INVENTORY, body[..n].to_vec()),
                peer,
            ).status,
            STATUS_OK
        );

        report.sequence = 2;

        assert_eq!(heartbeat(&report).status, STATUS_OK);

        build.sequence = 2;

        let inspection = exchange(&build);
        assert_eq!(inspection.status, STATUS_OK);

        let status =
            decode_preparation_status(&inspection.body).unwrap();

        assert_eq!(status.desired, 2);
        assert_eq!(status.missing, 1);
        assert_eq!(status.copyable, 1);

        // Existing desired ordering is preserved.
        assert_eq!(
            read_desired(&base, &resolved).unwrap().unwrap(),
            vec![(0, 1), (0, 0)]
        );

        build.action = BUILD_BEGIN;

        let grant = exchange(&build);
        assert_eq!(grant.status, STATUS_OK);

        let grant = decode_build_reply(&grant.body).unwrap();

        assert_eq!(grant.total, 1);
        assert_eq!(grant.base_used, 1);

        build.ticket = grant.ticket;
        build.action = BUILD_PAGE;

        let page = exchange(&build);
        assert_eq!(page.status, STATUS_OK);

        let page = decode_build_reply(&page.body).unwrap();

        assert_eq!(decode_build_row(page.rows), Some((0, 0)));

        // Explicitly report one additional published block.
        report.sequence = 3;
        report.used_blocks = 2;
        report.build_done = 1;
        report.build_total = 1;

        assert_eq!(heartbeat(&report).status, STATUS_OK);

        build.sequence = 3;
        build.action = BUILD_RENEW;

        assert_eq!(exchange(&build).status, STATUS_OK);

        build.action = BUILD_FINISH;

        let finished = exchange(&build);
        assert_eq!(finished.status, STATUS_OK);

        assert_eq!(
            decode_build_reply(&finished.body).unwrap().lease_ms,
            0
        );

        // Reading historical evidence did not remove the old profile.
        let history = read_history(&base, &resolved).unwrap();

        assert_eq!(history.total_hot, 1);
        assert_eq!(history.rows.values().next().unwrap().hits, 2);
    }

    #[test]
    fn foreign_archive_must_not_create_profile() {
        let fixture = Fixture::new();
        let base = fixture.root.join("learning");

        let mut batch = fixture.batch.clone();
        batch.archive = [8; 16];

        let mut store = PersistentLearning::new(base.clone());

        assert!(store.observe(
            Arc::clone(&fixture.catalogue),
            TelemetryMode::Learn,
            &batch,
        ).is_err());

        assert!(!base.exists());
    }

    #[test]
    fn unknown_volume_and_out_of_bounds_read_are_not_learned() {
        let fixture = Fixture::new();
        let base = fixture.root.join("learning");

        let mut batch = fixture.batch.clone();

        batch.events[0].offset = 1024 * 1024;
        batch.volumes.insert(2, b"unknown.pak".to_vec());

        let mut foreign = batch.events[0].clone();
        foreign.volume = 2;
        foreign.offset = 0;
        batch.events.push(foreign);

        let mut store = PersistentLearning::new(base);

        store.observe(
            Arc::clone(&fixture.catalogue),
            TelemetryMode::Learn,
            &batch,
        ).unwrap();

        assert_eq!(store.pending_count(), 0);
    }

    #[test]
    fn corrupted_shard_is_not_overwritten() {
        let fixture = Fixture::new();
        let base = fixture.root.join("learning");

        let id = resolve(&fixture.catalogue, &fixture.batch).unwrap().id;

        let key = ShardKey {
            id,
            volume: 0,
            shard: 0,
        };

        let path = key.path(&base);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, b"CORRUPTED").unwrap();

        let mut store = PersistentLearning::new(base);

        store.observe(
            Arc::clone(&fixture.catalogue),
            TelemetryMode::Learn,
            &fixture.batch,
        ).unwrap();

        assert!(store.flush().is_err());
        assert_eq!(store.pending_count(), 1);
        assert_eq!(fs::read(&path).unwrap(), b"CORRUPTED");
    }
}
