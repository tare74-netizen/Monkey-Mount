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

fn atomic_write(path: &Path, bytes: &[u8]) -> io::Result<()> {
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
            "persistent_eviction_history": false
        })
    }
}


// A received inventory is an observation of a console's published map.
// It is not the desired SSD plan and never authorizes a future read.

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
}

pub struct InventoryStore {
    base: PathBuf,
    uploads: BTreeMap<crate::control_sync::SyncKey, InventoryUpload>,
    latest: Option<serde_json::Value>,
}

impl InventoryStore {
    pub fn new(base: PathBuf) -> Self {
        Self {
            base,
            uploads: BTreeMap::new(),
            latest: None,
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
                "payload_crc_remeasured": false
            }));
        }

        // A final-page ACK is issued only after durable publication.
        Ok(page.end())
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
            "desired_map_enabled": false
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
