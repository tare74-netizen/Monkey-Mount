// SPDX-License-Identifier: GPL-3.0-or-later

use crate::server_dispatch::ServerDispatcher;
use serde::Serialize;
use std::io;
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};

#[derive(Debug, Clone, Default, Serialize)]
pub struct ScanStatus {
    pub running: bool,
    pub completed: u64,
    pub failed: u64,
    pub last_error: Option<String>,
}

pub struct LibraryManagement {
    dispatcher: Arc<ServerDispatcher>,
    status: Arc<Mutex<ScanStatus>>,
    worker: Mutex<Option<JoinHandle<()>>>,
}

impl LibraryManagement {
    pub fn new(dispatcher: Arc<ServerDispatcher>) -> Self {
        Self {
            dispatcher,
            status: Arc::new(Mutex::new(ScanStatus::default())),
            worker: Mutex::new(None),
        }
    }

    pub fn status(&self) -> ScanStatus {
        self.status
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    pub fn start_scan(&self) -> io::Result<bool> {
        self.start_scan_internal(None)
    }

    pub fn start_saved_scan(&self, config: crate::config::Config) -> io::Result<bool> {
        config.validate()?;
        self.start_scan_internal(Some(config))
    }

    fn start_scan_internal(&self, candidate: Option<crate::config::Config>) -> io::Result<bool> {
        let mut worker = self
            .worker
            .lock()
            .map_err(|_| io::Error::other("Library worker lock poisoned"))?;

        if worker.as_ref().is_some_and(|w| !w.is_finished()) {
            return Ok(false);
        }

        if let Some(previous) = worker.take() {
            if previous.join().is_err() {
                let mut status = self.status.lock().unwrap_or_else(|e| e.into_inner());

                status.running = false;
                status.failed = status.failed.saturating_add(1);
                status.last_error = Some("Scan worker panicked".into());
            }
        }

        {
            let mut status = self.status.lock().unwrap_or_else(|e| e.into_inner());

            status.running = true;
            status.last_error = None;
        }

        let dispatcher = Arc::clone(&self.dispatcher);
        let state = Arc::clone(&self.status);

        let result = thread::Builder::new()
            .name("management-library-scan".into())
            .spawn(move || {
                let result = match candidate {
                    Some(config) => dispatcher
                        .data()
                        .replace_library(config.roots, config.depth),
                    None => dispatcher.data().refresh().map(|_| ()),
                };

                let mut status = state.lock().unwrap_or_else(|e| e.into_inner());

                status.running = false;

                match result {
                    Ok(_) => {
                        status.completed = status.completed.saturating_add(1);

                        dispatcher
                            .stats()
                            .record_event("Management catalogue refreshed");
                    }
                    Err(error) => {
                        status.failed = status.failed.saturating_add(1);

                        status.last_error = Some(error.to_string());

                        dispatcher
                            .stats()
                            .record_event("Management catalogue refresh failed");
                    }
                }
            });

        match result {
            Ok(handle) => {
                *worker = Some(handle);
                Ok(true)
            }
            Err(error) => {
                let mut status = self.status.lock().unwrap_or_else(|e| e.into_inner());

                status.running = false;
                status.failed = status.failed.saturating_add(1);
                status.last_error = Some(error.to_string());

                Err(error)
            }
        }
    }

    pub fn clear_cache(&self) {
        self.dispatcher.engine().cache().clear();

        self.dispatcher
            .stats()
            .record_event("Management RAM cache cleared");
    }

    pub fn wait(&self) -> io::Result<()> {
        let mut worker = self
            .worker
            .lock()
            .map_err(|_| io::Error::other("Library worker lock poisoned"))?;

        if let Some(handle) = worker.take() {
            if handle.join().is_err() {
                let mut status = self.status.lock().unwrap_or_else(|e| e.into_inner());

                status.running = false;
                status.failed = status.failed.saturating_add(1);
                status.last_error = Some("Scan worker panicked".into());

                return Err(io::Error::other("Scan worker panicked"));
            }
        }

        Ok(())
    }
}

impl Drop for LibraryManagement {
    fn drop(&mut self) {
        let _ = self.wait();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cache::RamCache;
    use crate::config::{Config, Root};
    use crate::protocol::*;
    use crate::reader::ReadEngine;
    use std::fs;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};

    static NEXT: AtomicU64 = AtomicU64::new(0);

    struct Fixture {
        root: PathBuf,
        library: LibraryManagement,
        dispatcher: Arc<ServerDispatcher>,
    }

    impl Fixture {
        fn new() -> Self {
            let root = loop {
                let id = NEXT.fetch_add(1, Ordering::Relaxed);

                let path = std::env::temp_dir().join(format!(
                    "monkey-management-library-{}-{id}",
                    std::process::id()
                ));

                match fs::create_dir(&path) {
                    Ok(()) => break path,
                    Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
                    Err(e) => panic!("{e}"),
                }
            };

            fs::create_dir(root.join("sce_sys")).unwrap();
            fs::write(root.join("sce_sys/param.json"), b"{}").unwrap();
            fs::write(root.join("eboot.bin"), b"fixture").unwrap();
            fs::write(root.join("ampr_zstd.index"), b"fixture").unwrap();
            fs::write(root.join("data.pak"), vec![42; 262144]).unwrap();

            let config = Config {
                roots: vec![Root {
                    path: root.to_string_lossy().into_owned(),
                    alias: String::new(),
                }],
                cache_mib: 32,
                prefetch_mib: 0,
                adaptive: false,
                ..Config::default()
            };

            let cache = Arc::new(RamCache::new(config.cache_bytes()));
            let engine = Arc::new(ReadEngine::new(cache));

            let dispatcher = Arc::new(ServerDispatcher::new(config, engine).unwrap());

            let library = LibraryManagement::new(Arc::clone(&dispatcher));

            Self {
                root,
                library,
                dispatcher,
            }
        }

        fn read(&self) {
            let reply = self.dispatcher.execute(&Request {
                op: OP_READ,
                id: 1,
                offset: 0,
                length: 262144,
                payload: b"data.pak".to_vec(),
            });

            assert_eq!(reply.status, STATUS_OK);
            assert_eq!(reply.body, vec![42; 262144]);
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = self.library.wait();
            let _ = fs::remove_dir_all(&self.root);
        }
    }

    #[test]
    fn initial_status() {
        let f = Fixture::new();
        let status = f.library.status();

        assert!(!status.running);
        assert_eq!(status.completed, 0);
        assert_eq!(status.failed, 0);
        assert!(status.last_error.is_none());
    }

    #[test]
    fn scan_publishes_new_catalogue() {
        let f = Fixture::new();

        fs::write(f.root.join("new.pak"), b"new").unwrap();

        assert!(f.library.start_scan().unwrap());
        f.library.wait().unwrap();

        assert!(f.dispatcher.data().snapshot().lookup("new.pak").is_some());

        assert_eq!(f.library.status().completed, 1);
        assert!(!f.library.status().running);
    }

    #[test]
    fn previous_catalogue_remains_valid() {
        let f = Fixture::new();
        let old = f.dispatcher.data().snapshot();

        fs::write(f.root.join("new.pak"), b"new").unwrap();

        f.library.start_scan().unwrap();
        f.library.wait().unwrap();

        assert!(old.lookup("new.pak").is_none());
        assert!(old.lookup("data.pak").is_some());

        f.read();
    }

    #[test]
    fn failed_scan_preserves_catalogue() {
        let f = Fixture::new();
        let old = f.dispatcher.data().snapshot();

        fs::remove_dir_all(&f.root).unwrap();

        f.library.start_scan().unwrap();
        f.library.wait().unwrap();

        let current = f.dispatcher.data().snapshot();

        assert!(Arc::ptr_eq(&old, &current));

        let status = f.library.status();

        assert_eq!(status.failed, 1);
        assert!(status.last_error.is_some());
        assert!(!status.running);
    }

    #[test]
    fn repeated_scans() {
        let f = Fixture::new();

        for _ in 0..3 {
            assert!(f.library.start_scan().unwrap());
            f.library.wait().unwrap();
        }

        assert_eq!(f.library.status().completed, 3);
    }

    #[test]
    fn clear_cache_preserves_data_and_budget() {
        let f = Fixture::new();

        f.read();

        let cache = f.dispatcher.engine().cache();
        let before = cache.stats();

        assert!(before.used > 0);

        f.library.clear_cache();

        let after = cache.stats();

        assert_eq!(after.used, 0);
        assert_eq!(after.entries, 0);
        assert_eq!(after.budget, before.budget);

        f.read();

        assert!(cache.stats().used > 0);
    }

    #[test]
    fn scan_and_reads_can_overlap() {
        let f = Fixture::new();

        f.library.start_scan().unwrap();

        for _ in 0..32 {
            f.read();
        }

        f.library.wait().unwrap();

        assert_eq!(f.library.status().completed, 1);
    }

    #[test]
    fn replacement_publishes_new_root() {
        let f = Fixture::new();
        let other = Fixture::new();

        fs::write(other.root.join("replacement.pak"), b"new").unwrap();

        let data = f.dispatcher.data();
        let old = data.snapshot();

        let mut candidate = data.active_library_config().unwrap();

        candidate.roots = vec![Root {
            path: other.root.to_string_lossy().into_owned(),
            alias: String::new(),
        }];

        data.replace_library(candidate.roots.clone(), candidate.depth)
            .unwrap();

        let current = data.snapshot();

        assert!(!Arc::ptr_eq(&old, &current));
        assert!(current.lookup("replacement.pak").is_some());
        assert!(old.lookup("replacement.pak").is_none());
        assert!(old.lookup("data.pak").is_some());

        assert_eq!(data.active_library_config().unwrap(), candidate);
    }

    #[test]
    fn replacement_failure_preserves_active_library() {
        let f = Fixture::new();

        let data = f.dispatcher.data();
        let old = data.snapshot();
        let config = data.active_library_config().unwrap();

        let missing = vec![Root {
            path: f
                .root
                .join("missing-directory")
                .to_string_lossy()
                .into_owned(),
            alias: String::new(),
        }];

        assert!(data.replace_library(missing, config.depth).is_err());

        assert!(Arc::ptr_eq(&old, &data.snapshot()));
        assert_eq!(data.active_library_config().unwrap(), config);

        f.read();
    }

    #[test]
    fn invalid_replacement_preserves_active_library() {
        let f = Fixture::new();

        let data = f.dispatcher.data();
        let old = data.snapshot();
        let config = data.active_library_config().unwrap();

        assert!(data.replace_library(config.roots.clone(), 0).is_err());

        assert!(Arc::ptr_eq(&old, &data.snapshot()));
        assert_eq!(data.active_library_config().unwrap(), config);

        f.read();
    }

    #[test]
    fn refresh_uses_replacement_configuration() {
        let f = Fixture::new();
        let other = Fixture::new();

        let data = f.dispatcher.data();
        let config = data.active_library_config().unwrap();

        data.replace_library(
            vec![Root {
                path: other.root.to_string_lossy().into_owned(),
                alias: String::new(),
            }],
            config.depth,
        )
        .unwrap();

        fs::write(other.root.join("after-replacement.pak"), b"new").unwrap();

        fs::write(f.root.join("old-root-only.pak"), b"old").unwrap();

        data.refresh().unwrap();

        let current = data.snapshot();

        assert!(current.lookup("after-replacement.pak").is_some());
        assert!(current.lookup("old-root-only.pak").is_none());
    }

    #[test]
    fn replacement_reads_new_file_contents() {
        let f = Fixture::new();
        let other = Fixture::new();

        f.read();

        let expected = vec![91; 262144];

        fs::write(other.root.join("data.pak"), &expected).unwrap();

        let data = f.dispatcher.data();
        let config = data.active_library_config().unwrap();

        data.replace_library(
            vec![Root {
                path: other.root.to_string_lossy().into_owned(),
                alias: String::new(),
            }],
            config.depth,
        )
        .unwrap();

        let reply = f.dispatcher.execute(&Request {
            op: OP_READ,
            id: 2,
            offset: 0,
            length: 262144,
            payload: b"data.pak".to_vec(),
        });

        assert_eq!(reply.status, STATUS_OK);
        assert_eq!(reply.body, expected);

        assert_eq!(fs::read(f.root.join("data.pak")).unwrap(), vec![42; 262144]);
    }

    #[test]
    fn saved_scan_activates_selected_root() {
        let f = Fixture::new();
        let other = Fixture::new();

        fs::write(other.root.join("selected.pak"), b"new").unwrap();

        let mut candidate = f.dispatcher.data().active_library_config().unwrap();

        candidate.roots = vec![Root {
            path: other.root.to_string_lossy().into_owned(),
            alias: String::new(),
        }];

        assert!(f.library.start_saved_scan(candidate.clone()).unwrap());
        f.library.wait().unwrap();

        assert_eq!(
            f.dispatcher.data().active_library_config().unwrap(),
            candidate
        );

        assert!(
            f.dispatcher
                .data()
                .snapshot()
                .lookup("selected.pak")
                .is_some()
        );

        assert_eq!(f.library.status().completed, 1);
    }

    #[test]
    fn saved_scan_failure_keeps_previous_library() {
        let f = Fixture::new();

        let original = f.dispatcher.data().active_library_config().unwrap();

        let old = f.dispatcher.data().snapshot();
        let mut candidate = original.clone();

        candidate.roots = vec![Root {
            path: f.root.join("missing").to_string_lossy().into_owned(),
            alias: String::new(),
        }];

        assert!(f.library.start_saved_scan(candidate).unwrap());
        f.library.wait().unwrap();

        assert_eq!(f.library.status().failed, 1);
        assert!(f.library.status().last_error.is_some());

        assert!(Arc::ptr_eq(&old, &f.dispatcher.data().snapshot()));

        assert_eq!(
            f.dispatcher.data().active_library_config().unwrap(),
            original
        );

        f.read();
    }

    #[test]
    fn saved_scan_rejects_invalid_configuration() {
        let f = Fixture::new();

        let mut candidate = f.dispatcher.data().active_library_config().unwrap();

        candidate.depth = 0;

        assert!(f.library.start_saved_scan(candidate).is_err());
        assert!(!f.library.status().running);
        assert_eq!(f.library.status().completed, 0);

        f.read();
    }

    #[test]
    fn saved_scan_can_remove_all_roots() {
        let f = Fixture::new();

        let mut candidate = f.dispatcher.data().active_library_config().unwrap();

        candidate.roots.clear();

        assert!(f.library.start_saved_scan(candidate.clone()).unwrap());
        f.library.wait().unwrap();

        assert_eq!(
            f.dispatcher.data().active_library_config().unwrap(),
            candidate
        );

        assert!(f.dispatcher.data().snapshot().lookup("data.pak").is_none());

        assert!(f.root.join("data.pak").is_file());
        assert_eq!(f.library.status().completed, 1);
    }
}
