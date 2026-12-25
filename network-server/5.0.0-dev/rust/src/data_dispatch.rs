// SPDX-License-Identifier: GPL-3.0-or-later

use crate::catalogue::{Catalogue, open_row};
use crate::config::{Config, valid_rel};
use crate::dispatch::{Operation, classify};
use crate::protocol::*;
use crate::reader::ReadEngine;

use std::io;
use std::sync::{Arc, Mutex, RwLock};

#[derive(Debug)]
pub struct Reply {
    pub status: u32,
    pub value: u64,
    pub body: Vec<u8>,
}

impl Reply {
    pub fn ok(value: u64, body: Vec<u8>) -> Self {
        Self {
            status: STATUS_OK,
            value,
            body,
        }
    }

    pub fn error(status: u32) -> Self {
        Self {
            status,
            value: 0,
            body: Vec::new(),
        }
    }

    pub fn from_io(error: io::Error) -> Self {
        if error
            .get_ref()
            .and_then(|source| source.downcast_ref::<crate::catalogue::CatalogueOverflow>())
            .is_some()
        {
            return Self::error(STATUS_OVERFLOW);
        }

        Self::error(match error.kind() {
            io::ErrorKind::NotFound => STATUS_NOT_FOUND,
            io::ErrorKind::InvalidInput | io::ErrorKind::InvalidData => STATUS_INVALID,
            _ => STATUS_IO,
        })
    }

    pub fn write(&self, writer: &mut impl io::Write, id: u32) -> io::Result<()> {
        write_response(writer, self.status, id, self.value, &self.body)
    }
}

pub struct DataDispatcher {
    config: Mutex<Config>,
    catalogue: RwLock<Arc<Catalogue>>,
    scan_lock: Mutex<()>,
    engine: Arc<ReadEngine>,
}

impl DataDispatcher {
    pub fn new(config: Config, engine: Arc<ReadEngine>) -> io::Result<Self> {
        let catalogue = Catalogue::scan(&config)?;

        Ok(Self {
            config: Mutex::new(config),
            catalogue: RwLock::new(Arc::new(catalogue)),
            scan_lock: Mutex::new(()),
            engine,
        })
    }

    pub fn snapshot(&self) -> Arc<Catalogue> {
        Arc::clone(&self.catalogue.read().unwrap())
    }

    pub fn refresh(&self) -> io::Result<Vec<u8>> {
        // Serialize refresh operations without blocking readers.
        let _scan = self
            .scan_lock
            .lock()
            .map_err(|_| io::Error::other("Catalogue scan lock poisoned"))?;

        // Scan outside the catalogue publication lock.
        let config = self
            .config
            .lock()
            .map_err(|_| io::Error::other("Catalogue configuration poisoned"))?;

        let next = Arc::new(Catalogue::scan(&config)?);

        let body = next.json().to_vec();

        // Publish only a complete successful scan.
        *self.catalogue.write().unwrap() = next;

        Ok(body)
    }

    pub fn active_library_config(&self) -> io::Result<Config> {
        self.config
            .lock()
            .map(|config| config.clone())
            .map_err(|_| io::Error::other("Catalogue configuration poisoned"))
    }

    pub fn replace_library(&self, roots: Vec<crate::config::Root>, depth: u32) -> io::Result<()> {
        let _scan = self
            .scan_lock
            .lock()
            .map_err(|_| io::Error::other("Catalogue scan lock poisoned"))?;

        let mut candidate = self.active_library_config()?;

        candidate.roots = roots;
        candidate.depth = depth;

        candidate.validate()?;

        let next = Arc::new(Catalogue::scan(&candidate)?);

        let mut config = self
            .config
            .lock()
            .map_err(|_| io::Error::other("Catalogue configuration poisoned"))?;

        let mut catalogue = self
            .catalogue
            .write()
            .map_err(|_| io::Error::other("Catalogue publication poisoned"))?;

        *catalogue = next;
        *config = candidate;

        Ok(())
    }

    pub fn execute(&self, request: &Request) -> Option<Reply> {
        let op = match classify(request) {
            Ok(op) => op,
            Err(status) => {
                return Some(Reply::error(status));
            }
        };

        match op {
            Operation::Catalogue => Some(match self.refresh() {
                Ok(body) => Reply::ok(0, body),
                Err(error) => Reply::from_io(error),
            }),

            Operation::Stat | Operation::Read => Some(self.file_request(request, op)),

            // Other operations belong to later dispatchers.
            _ => None,
        }
    }

    fn file_request(&self, request: &Request, op: Operation) -> Reply {
        let path = match std::str::from_utf8(&request.payload) {
            Ok(path) if valid_rel(path) => path,
            _ => return Reply::error(STATUS_INVALID),
        };

        let catalogue = self.snapshot();

        let Some(row) = catalogue.lookup(path) else {
            return Reply::error(STATUS_NOT_FOUND);
        };

        if op == Operation::Stat {
            return match open_row(row) {
                Ok(_) => Reply::ok(row.size, Vec::new()),
                Err(error) => Reply::from_io(error),
            };
        }

        match self
            .engine
            .read(row, request.offset, request.length as usize)
        {
            Ok(body) => Reply::ok(row.size, body),
            Err(error) => Reply::from_io(error),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cache::RamCache;
    use crate::config::Root;
    use std::fs;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};

    static NEXT: AtomicU64 = AtomicU64::new(0);

    struct Fixture {
        root: PathBuf,
        dispatcher: DataDispatcher,
    }

    impl Fixture {
        fn new() -> Self {
            let root = std::env::temp_dir().join(format!(
                "monkey-dispatch-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));

            fs::create_dir(&root).unwrap();
            fs::create_dir(root.join("sce_sys")).unwrap();

            fs::write(root.join("eboot.bin"), b"fixture").unwrap();

            fs::write(root.join("ampr_zstd.index"), b"index").unwrap();

            fs::write(root.join("sce_sys/param.json"), b"{}").unwrap();

            fs::write(root.join("data.pak"), b"0123456789").unwrap();

            let config = Config {
                roots: vec![Root {
                    path: root.to_string_lossy().into_owned(),
                    alias: String::new(),
                }],
                ..Config::default()
            };

            let engine = Arc::new(ReadEngine::new(Arc::new(RamCache::new(1024 * 1024))));

            let dispatcher = DataDispatcher::new(config, engine).unwrap();

            Self { root, dispatcher }
        }

        fn request(&self, op: u32, path: &str, offset: u64, length: u32) -> Reply {
            self.dispatcher
                .execute(&Request {
                    op,
                    id: 1,
                    offset,
                    length,
                    payload: path.as_bytes().to_vec(),
                })
                .unwrap()
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.root);
        }
    }

    #[test]
    fn catalogue_response() {
        let t = Fixture::new();

        let r = t.request(OP_CATALOG, "", 0, 0);

        assert_eq!(r.status, STATUS_OK);
        assert_eq!(r.value, 0);

        let json: serde_json::Value = serde_json::from_slice(&r.body).unwrap();

        assert!(json.is_array());
    }

    #[test]
    fn stat_response() {
        let t = Fixture::new();

        let r = t.request(OP_STAT, "data.pak", 0, 0);

        assert_eq!(r.status, STATUS_OK);
        assert_eq!(r.value, 10);
        assert!(r.body.is_empty());
    }

    #[test]
    fn exact_read() {
        let t = Fixture::new();

        let r = t.request(OP_READ, "data.pak", 2, 4);

        assert_eq!(r.status, STATUS_OK);
        assert_eq!(r.value, 10);
        assert_eq!(r.body, b"2345");
    }

    #[test]
    fn eof_read() {
        let t = Fixture::new();

        let r = t.request(OP_READ, "data.pak", 8, 100);

        assert_eq!(r.status, STATUS_OK);
        assert_eq!(r.value, 10);
        assert_eq!(r.body, b"89");

        let r = t.request(OP_READ, "data.pak", 10, 100);

        assert_eq!(r.status, STATUS_OK);
        assert!(r.body.is_empty());
    }

    #[test]
    fn invalid_and_missing() {
        let t = Fixture::new();

        let r = t.request(OP_READ, "../data.pak", 0, 1);
        assert_eq!(r.status, STATUS_INVALID);

        let r = t.request(OP_READ, "missing.pak", 0, 1);
        assert_eq!(r.status, STATUS_NOT_FOUND);

        let r = t.request(OP_READ, "data.pak", 11, 1);
        assert_eq!(r.status, STATUS_INVALID);

        assert_eq!(r.value, 0);
        assert!(r.body.is_empty());
    }

    #[test]
    fn catalogue_refresh() {
        let t = Fixture::new();

        fs::write(t.root.join("new.pak"), b"new").unwrap();

        assert!(t.dispatcher.snapshot().lookup("new.pak").is_none());

        assert_eq!(t.request(OP_CATALOG, "", 0, 0).status, STATUS_OK);

        assert!(t.dispatcher.snapshot().lookup("new.pak").is_some());
    }

    #[test]
    fn control_not_executed_by_data_dispatcher() {
        let t = Fixture::new();

        for op in [OP_TELEMETRY, OP_SSD_PLAN] {
            let r = t.dispatcher.execute(&Request {
                op,
                id: 1,
                offset: 0,
                length: 0,
                payload: vec![1],
            });

            assert!(r.is_none());
        }
    }

    #[test]
    fn readers_do_not_require_scan_lock() {
        let t = Fixture::new();

        let _scan = t.dispatcher.scan_lock.lock().unwrap();

        let snapshot = t.dispatcher.snapshot();

        assert!(snapshot.lookup("data.pak").is_some());

        let r = t.request(OP_READ, "data.pak", 2, 4);

        assert_eq!(r.status, STATUS_OK);
        assert_eq!(r.body, b"2345");
    }

    #[test]
    fn previous_snapshot_survives_refresh() {
        let t = Fixture::new();

        let old = t.dispatcher.snapshot();

        fs::write(t.root.join("new.pak"), b"new").unwrap();

        t.dispatcher.refresh().unwrap();

        let new = t.dispatcher.snapshot();

        assert!(!Arc::ptr_eq(&old, &new));
        assert!(old.lookup("new.pak").is_none());
        assert!(new.lookup("new.pak").is_some());
    }

    #[test]
    fn failed_refresh_preserves_snapshot() {
        let t = Fixture::new();

        let old = t.dispatcher.snapshot();

        fs::remove_dir_all(&t.root).unwrap();

        assert!(t.dispatcher.refresh().is_err());

        let current = t.dispatcher.snapshot();

        assert!(Arc::ptr_eq(&old, &current));
    }

    #[test]
    fn response_wire_format() {
        let mut bytes = Vec::new();

        Reply::ok(10, b"abc".to_vec())
            .write(&mut bytes, 42)
            .unwrap();

        assert_eq!(bytes.len(), 27);
        assert_eq!(&bytes[..4], b"BNP2");
        assert_eq!(&bytes[4..8], &0u32.to_be_bytes());
        assert_eq!(&bytes[8..12], &42u32.to_be_bytes());
        assert_eq!(&bytes[12..20], &10u64.to_be_bytes());
        assert_eq!(&bytes[20..24], &3u32.to_be_bytes());
        assert_eq!(&bytes[24..], b"abc");
    }
}

#[cfg(test)]
mod error_mapping_tests {
    use super::*;

    #[test]
    fn legacy_error_codes_preserved() {
        for (kind, expected) in [
            (io::ErrorKind::NotFound, STATUS_NOT_FOUND),
            (io::ErrorKind::InvalidInput, STATUS_INVALID),
            (io::ErrorKind::InvalidData, STATUS_INVALID),
            (io::ErrorKind::PermissionDenied, STATUS_IO),
            (io::ErrorKind::UnexpectedEof, STATUS_IO),
            (io::ErrorKind::Other, STATUS_IO),
        ] {
            let reply = Reply::from_io(io::Error::new(kind, "fixture"));

            assert_eq!(reply.status, expected);
            assert_eq!(reply.value, 0);
            assert!(reply.body.is_empty());
        }
    }
}
