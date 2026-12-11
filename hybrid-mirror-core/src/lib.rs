pub mod reader;
pub mod policy;
pub mod transport;
pub mod backend;
pub mod controller;
pub mod profile;
pub mod multi_volume;
#[cfg(target_os = "linux")]
pub mod host_session;

use std::{
    fs::{File, OpenOptions},
    io::{self, Read, Write, Seek, SeekFrom},
    os::unix::fs::FileExt,
    path::Path,
    sync::{
        Mutex, RwLock,
        atomic::{AtomicU64, Ordering},
    },
};

pub use hybrid_mirror_portable::storage::Range;

use hybrid_mirror_portable::storage::{
    crc32 as crc,
    encode_record,
    decode_record,
    Record,
};

const MAGIC: &[u8; 8] = b"BMCF0001";

#[derive(Clone, Copy)]
struct Slot {
    offset: u64,
    checksum: u32,
}

struct State {
    slots: Vec<Option<Slot>>,
    used: u64,
}

struct Writer {
    journal: File,
    failed: bool,
}

pub struct Mirror {
    data: File,
    ranges: Vec<Range>,
    source_size: u64,
    cap: AtomicU64,
    state: RwLock<State>,
    writer: Mutex<Writer>,
}

fn invalid() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        "Invalid compact mirror metadata"
    )
}

fn header(
    identity: [u8; 32],
    size: u64,
    ranges: &[Range],
) -> Vec<u8> {
    let mut h = Vec::new();

    h.extend(MAGIC);
    h.extend(identity);
    h.extend(size.to_le_bytes());
    h.extend((ranges.len() as u64).to_le_bytes());

    for r in ranges {
        h.extend(r.offset.to_le_bytes());
        h.extend(r.len.to_le_bytes());
    }

    h
}

impl Mirror {
    pub fn open(
        dir: &Path,
        identity: [u8; 32],
        size: u64,
        ranges: Vec<Range>,
        cap: u64,
    ) -> io::Result<Self> {

        if ranges.len() > u32::MAX as usize {
            return Err(invalid());
        }

        let mut end = 0u64;

        for r in &ranges {
            if r.len == 0 || r.offset < end {
                return Err(invalid());
            }

            end = r.offset
                .checked_add(r.len as u64)
                .filter(|v| *v <= size)
                .ok_or_else(invalid)?;
        }

        let h = header(identity, size, &ranges);

        std::fs::create_dir_all(dir)?;

        let dp = dir.join("compact.data");
        let jp = dir.join("compact.map");

        let (data, mut journal) =
            match (dp.exists(), jp.exists()) {
                (false, false) => {
                    let d = OpenOptions::new()
                        .read(true)
                        .write(true)
                        .create_new(true)
                        .open(dp)?;

                    let mut j = OpenOptions::new()
                        .read(true)
                        .append(true)
                        .create_new(true)
                        .open(jp)?;

                    j.try_lock().map_err(
                        |e| io::Error::other(e.to_string())
                    )?;

                    // No preallocation.
                    // Data file starts at zero bytes.
                    d.sync_all()?;

                    j.write_all(&h)?;
                    j.sync_all()?;

                    File::open(dir)?.sync_all()?;

                    (d, j)
                }

                (true, true) => {
                    let j = OpenOptions::new()
                        .read(true)
                        .append(true)
                        .open(jp)?;

                    j.try_lock().map_err(
                        |e| io::Error::other(e.to_string())
                    )?;

                    let d = OpenOptions::new()
                        .read(true)
                        .write(true)
                        .open(dp)?;

                    (d, j)
                }

                _ => return Err(invalid()),
            };

        journal.seek(SeekFrom::Start(0))?;

        let mut got = vec![0; h.len()];
        journal.read_exact(&mut got)?;

        if got != h {
            return Err(invalid());
        }

        let mut slots = vec![None; ranges.len()];
        let mut used = 0u64;
        let mut valid = h.len() as u64;

        loop {
            let mut rec = [0u8; 12];
            let mut n = 0;

            while n < rec.len() {
                let k = journal.read(&mut rec[n..])?;
                if k == 0 { break; }
                n += k;
            }

            if n == 0 { break; }

            let decoded = if n == 12 {
                decode_record(&rec)
            } else {
                None
            };

            let Some(record) = decoded else {
                if journal.metadata()?.len()
                    > valid + n as u64
                {
                    return Err(invalid());
                }

                journal.set_len(valid)?;
                journal.sync_all()?;
                break;
            };

            let id = record.id as usize;

            let slot = slots.get_mut(id)
                .ok_or_else(invalid)?;

            if slot.is_some() {
                return Err(invalid());
            }

            *slot = Some(Slot {
                offset: used,
                checksum: record.checksum,
            });

            used = used
                .checked_add(ranges[id].len as u64)
                .filter(|v| *v <= size)
                .ok_or_else(invalid)?;

            valid += 12;
        }

        let actual = data.metadata()?.len();

        if actual < used {
            return Err(invalid());
        }

        // Recover unpublished bytes after interrupted writes.
        if actual > used {
            data.set_len(used)?;
            data.sync_all()?;
        }

        Ok(Self {
            data,
            ranges,
            source_size: size,
            cap: AtomicU64::new(cap.min(size)),
            state: RwLock::new(State { slots, used }),
            writer: Mutex::new(Writer {
                journal,
                failed: false,
            }),
        })
    }

    pub fn used(&self) -> u64 {
        self.state.read().unwrap().used
    }

    pub fn capacity(&self) -> u64 {
        self.cap.load(Ordering::Acquire)
    }

    pub fn set_capacity(&self, cap: u64) {
        let _guard = self.writer.lock().unwrap();

        self.cap.store(
            cap.min(self.source_size),
            Ordering::Release
        );
    }

    pub fn read_local(
        &self,
        id: usize,
        out: &mut [u8],
    ) -> bool {
        let Some(r) = self.ranges.get(id) else {
            return false;
        };

        if out.len() != r.len as usize {
            return false;
        }

        let Some(slot) =
            self.state.read().unwrap().slots[id]
        else {
            return false;
        };

        self.data.read_exact_at(
            out, slot.offset
        ).is_ok() && crc(out) == slot.checksum
    }

    pub fn store_batch(
        &self,
        items: &[(usize, &[u8])],
    ) -> io::Result<u64> {

        let mut w = self.writer.lock().unwrap();

        if w.failed {
            return Err(invalid());
        }

        let mut pending = Vec::new();
        let mut records = Vec::new();

        let start = self.used();
        let mut added = 0u64;
        let cap = self.capacity();

        {
            let s = self.state.read().unwrap();

            for &(id, b) in items {
                let r = self.ranges.get(id)
                    .ok_or_else(invalid)?;

                if b.len() != r.len as usize {
                    return Err(invalid());
                }

                if s.slots[id].is_some()
                    || pending.iter().any(
                        |(i, _, _, _)| *i == id
                    )
                {
                    continue;
                }

                let offset = start + added;

                let Some(next) = offset.checked_add(
                    b.len() as u64
                ) else {
                    return Err(invalid());
                };

                if next > cap {
                    continue;
                }

                pending.push((id, b, offset, crc(b)));
                added += b.len() as u64;
            }
        }

        if pending.is_empty() {
            return Ok(0);
        }

        for &(id, b, offset, sum) in &pending {
            if let Err(e) =
                self.data.write_all_at(b, offset)
            {
                w.failed = true;
                return Err(e);
            }

            records.extend_from_slice(
                &encode_record(Record {
                    id: id as u32,
                    checksum: sum,
                })
            );
        }

        if let Err(e) = self.data.sync_all()
            .and_then(|_| w.journal.write_all(&records))
            .and_then(|_| w.journal.sync_data())
        {
            w.failed = true;
            return Err(e);
        }

        let mut s = self.state.write().unwrap();

        for (id, _, offset, checksum) in pending {
            s.slots[id] = Some(Slot {
                offset,
                checksum,
            });
        }

        s.used += added;

        Ok(added)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compact_growth_persistence_and_limits() {
        let d = std::env::temp_dir().join(
            format!("compact-mirror-{}",
                std::process::id())
        );

        let _ = std::fs::remove_dir_all(&d);

        let ranges = vec![
            Range { offset: 64, len: 4 },
            Range { offset: 8192, len: 4 },
            Range { offset: 16384, len: 4 },
        ];

        let m = Mirror::open(
            &d, [7;32], 32768,
            ranges.clone(), 8
        ).unwrap();

        assert_eq!(
            m.data.metadata().unwrap().len(), 0
        );

        assert_eq!(
            m.store_batch(&[
                (2, b"wxyz"),
                (2, b"wxyz"),
                (0, b"abcd"),
                (1, b"efgh"),
            ]).unwrap(),
            8
        );

        assert_eq!(m.used(), 8);
        assert_eq!(
            m.data.metadata().unwrap().len(), 8
        );

        let mut out = [0;4];

        assert!(m.read_local(2, &mut out));
        assert_eq!(&out, b"wxyz");

        assert!(!m.read_local(1, &mut out));

        m.set_capacity(4);

        assert_eq!(
            m.store_batch(&[(1, b"efgh")]).unwrap(),
            0
        );

        drop(m);

        // Simulate unpublished tail after interruption.
        OpenOptions::new()
            .write(true)
            .open(d.join("compact.data"))
            .unwrap()
            .set_len(12)
            .unwrap();

        let m = Mirror::open(
            &d, [7;32], 32768,
            ranges, 12
        ).unwrap();

        assert_eq!(m.used(), 8);
        assert_eq!(
            m.data.metadata().unwrap().len(), 8
        );

        assert!(m.read_local(0, &mut out));
        assert_eq!(&out, b"abcd");

        assert_eq!(
            m.store_batch(&[(1, b"efgh")]).unwrap(),
            4
        );

        assert_eq!(
            m.data.metadata().unwrap().len(), 12
        );

        m.data.write_all_at(b"bad!", 0).unwrap();
        assert!(!m.read_local(2, &mut out));

        drop(m);

        std::fs::remove_dir_all(d).unwrap();
    }
}
