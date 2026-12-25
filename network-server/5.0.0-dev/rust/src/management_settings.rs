// SPDX-License-Identifier: GPL-3.0-or-later

use crate::config::Config;
use std::io;
use std::path::PathBuf;
use std::sync::Mutex;

// Classify live settings without changing the running services.
// Only fields with existing runtime controls are selected here.
#[derive(Debug, Clone)]
pub struct RuntimeSettingsPlan {
    effective: Config,
    restart_required: bool,
}

impl RuntimeSettingsPlan {
    pub fn new(running: &Config, pending: &Config) -> io::Result<Self> {
        running.validate()?;
        pending.validate()?;

        let mut effective = running.clone();

        effective.connections = pending.connections;
        effective.cache_mib = pending.cache_mib;
        effective.prefetch_mib = pending.prefetch_mib;
        effective.adaptive = pending.adaptive;
        effective.memory_guard = pending.memory_guard;
        effective.reserve_mib = pending.reserve_mib;

        // An inactive CONTROL service has no live admission controller.
        if running.control_enabled {
            effective.control_connections = pending.control_connections;
        }

        effective.validate()?;

        let restart_required = effective != *pending;

        Ok(Self {
            effective,
            restart_required,
        })
    }

    pub fn effective(&self) -> &Config {
        &self.effective
    }

    pub fn restart_required(&self) -> bool {
        self.restart_required
    }

    pub fn has_live_changes(&self, running: &Config) -> bool {
        self.effective != *running
    }
}

use crate::control_server::ControlLimit;
use crate::legacy_connections::LegacyConnections;
use crate::memory_guard::{GuardSettings, MemoryGuardControl};
use crate::server_dispatch::ServerDispatcher;
use std::sync::Arc;

// Management-only access to the existing runtime controls.
pub struct RuntimeControls {
    dispatcher: Arc<ServerDispatcher>,
    data: Arc<LegacyConnections>,
    control: Option<ControlLimit>,
    memory: MemoryGuardControl,
    effective: Mutex<Config>,
}

impl RuntimeControls {
    pub fn new(
        dispatcher: Arc<ServerDispatcher>,
        data: Arc<LegacyConnections>,
        control: Option<ControlLimit>,
        memory: MemoryGuardControl,
    ) -> Self {
        let effective = dispatcher.config().clone();

        Self {
            dispatcher,
            data,
            control,
            memory,
            effective: Mutex::new(effective),
        }
    }

    pub fn snapshot(&self) -> io::Result<Config> {
        let mut config = self
            .effective
            .lock()
            .map_err(|_| io::Error::other("Runtime settings state poisoned"))?
            .clone();

        let library = self.dispatcher.data().active_library_config()?;

        config.roots = library.roots;
        config.depth = library.depth;

        Ok(config)
    }

    pub fn control_available(&self) -> bool {
        self.control.is_some()
    }

    pub fn apply(&self, pending: &Config) -> io::Result<Config> {
        pending.validate()?;

        let mut running = self
            .effective
            .lock()
            .map_err(|_| io::Error::other("Runtime settings state poisoned"))?;

        let library = self.dispatcher.data().active_library_config()?;

        running.roots = library.roots;
        running.depth = library.depth;

        let plan = RuntimeSettingsPlan::new(&running, pending)?;

        let mut next = plan.effective().clone();

        // Configured CONTROL does not guarantee a live listener.
        if self.control.is_none() {
            next.control_connections = running.control_connections;
        }

        if next.connections != running.connections {
            self.data.configure(next.connections);
        }

        if next.control_connections != running.control_connections {
            if let Some(control) = &self.control {
                control.configure(next.control_connections);
            }
        }

        if next.prefetch_mib != running.prefetch_mib || next.adaptive != running.adaptive {
            self.dispatcher
                .prefetch()
                .configure(next.prefetch_mib, next.adaptive);
        }

        if next.cache_mib != running.cache_mib
            || next.memory_guard != running.memory_guard
            || next.reserve_mib != running.reserve_mib
        {
            self.memory.configure(GuardSettings {
                enabled: next.memory_guard,
                configured: next.cache_bytes(),
                reserve: u64::from(next.reserve_mib) * 1048576,
            });
        }

        self.dispatcher.update_statistics_config(&next);

        *running = next.clone();

        Ok(next)
    }
}

pub struct ManagementSettings {
    path: PathBuf,
    pending: Mutex<Config>,
    runtime: Option<Arc<RuntimeControls>>,
}

impl ManagementSettings {
    pub fn with_runtime(
        path: PathBuf,
        config: Config,
        runtime: Arc<RuntimeControls>,
    ) -> io::Result<Self> {
        let mut settings = Self::new(path, config)?;

        settings.runtime = Some(runtime);

        Ok(settings)
    }

    pub fn running_snapshot(&self, startup: &Config) -> io::Result<Config> {
        match &self.runtime {
            Some(runtime) => runtime.snapshot(),
            None => Ok(startup.clone()),
        }
    }

    pub fn control_available(&self) -> bool {
        self.runtime
            .as_ref()
            .is_some_and(|runtime| runtime.control_available())
    }

    pub fn new(path: PathBuf, config: Config) -> io::Result<Self> {
        config.validate()?;

        Ok(Self {
            path,
            pending: Mutex::new(config),
            runtime: None,
        })
    }

    pub fn snapshot(&self) -> io::Result<Config> {
        let pending = self
            .pending
            .lock()
            .map_err(|_| io::Error::other("Management settings state poisoned"))?;

        Ok(pending.clone())
    }

    pub fn update(&self, candidate: Config) -> io::Result<bool> {
        candidate.validate()?;

        let mut pending = self
            .pending
            .lock()
            .map_err(|_| io::Error::other("Management settings state poisoned"))?;

        if *pending == candidate && self.path.is_file() {
            // Permit retry of a previously persisted configuration.
            if let Some(runtime) = &self.runtime {
                runtime.apply(&candidate)?;
            }

            return Ok(false);
        }

        // Publish settings only after successful persistence.
        candidate.save(&self.path)?;

        *pending = candidate;

        // Never apply settings that failed persistence.
        if let Some(runtime) = &self.runtime {
            runtime.apply(&pending)?;
        }

        Ok(true)
    }

    pub fn restart_required(&self, running: &Config) -> io::Result<bool> {
        Ok(self.snapshot()? != self.running_snapshot(running)?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    static NEXT: AtomicU64 = AtomicU64::new(0);

    struct Fixture(PathBuf);

    impl Fixture {
        fn new() -> Self {
            loop {
                let id = NEXT.fetch_add(1, Ordering::Relaxed);

                let path = std::env::temp_dir().join(format!(
                    "monkey-management-settings-{}-{}",
                    std::process::id(),
                    id
                ));

                match std::fs::create_dir(&path) {
                    Ok(()) => return Self(path),
                    Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
                        continue;
                    }
                    Err(e) => panic!("{e}"),
                }
            }
        }

        fn path(&self) -> PathBuf {
            self.0.join("monkey-server.json")
        }

        fn settings(&self) -> ManagementSettings {
            ManagementSettings::new(self.path(), Config::default()).unwrap()
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn initial_settings_match_running_configuration() {
        let t = Fixture::new();
        let settings = t.settings();

        assert_eq!(settings.snapshot().unwrap(), Config::default());

        assert!(!settings.restart_required(&Config::default()).unwrap());
    }

    #[test]
    fn update_persists_and_publishes_settings() {
        let t = Fixture::new();
        let settings = t.settings();

        let candidate = Config {
            connections: 8,
            cache_mib: 1024,
            ..Config::default()
        };

        assert!(settings.update(candidate.clone()).unwrap());

        assert_eq!(settings.snapshot().unwrap(), candidate);
        assert_eq!(Config::load(&t.path()).unwrap(), candidate);
    }

    #[test]
    fn invalid_update_preserves_previous_settings() {
        let t = Fixture::new();
        let settings = t.settings();

        settings.update(Config::default()).unwrap();

        let original = std::fs::read(t.path()).unwrap();

        let invalid = Config {
            connections: 0,
            ..Config::default()
        };

        assert!(settings.update(invalid).is_err());

        assert_eq!(settings.snapshot().unwrap(), Config::default());

        assert_eq!(std::fs::read(t.path()).unwrap(), original);
    }

    #[test]
    fn persistence_failure_preserves_pending_settings() {
        let t = Fixture::new();
        let settings = t.settings();

        std::fs::create_dir(t.path()).unwrap();

        let candidate = Config {
            connections: 8,
            ..Config::default()
        };

        assert!(settings.update(candidate).is_err());

        assert_eq!(settings.snapshot().unwrap(), Config::default());
    }

    #[test]
    fn unchanged_settings_do_not_rewrite_file() {
        let t = Fixture::new();
        let settings = t.settings();

        assert!(settings.update(Config::default()).unwrap());
        assert!(!settings.update(Config::default()).unwrap());
    }

    #[test]
    fn restart_required_tracks_pending_configuration() {
        let t = Fixture::new();
        let settings = t.settings();
        let running = Config::default();

        let candidate = Config {
            connections: 8,
            ..running.clone()
        };

        settings.update(candidate).unwrap();

        assert!(settings.restart_required(&running).unwrap());

        settings.update(running.clone()).unwrap();

        assert!(!settings.restart_required(&running).unwrap());
    }

    #[test]
    fn control_settings_remain_independent() {
        let t = Fixture::new();
        let settings = t.settings();

        let candidate = Config {
            control_enabled: true,
            control_connections: 8,
            ..Config::default()
        };

        settings.update(candidate).unwrap();

        let saved = settings.snapshot().unwrap();

        assert_eq!(saved.connections, 4);
        assert_eq!(saved.control_connections, 8);
        assert_eq!(saved.port, 18773);
    }

    #[test]
    fn invalid_initial_configuration_is_rejected() {
        let t = Fixture::new();

        let invalid = Config {
            connections: 0,
            ..Config::default()
        };

        assert!(ManagementSettings::new(t.path(), invalid).is_err());
    }
}

#[cfg(test)]
mod runtime_plan_tests {
    use super::*;

    #[test]
    fn unchanged_settings_require_no_action() {
        let running = Config::default();

        let plan = RuntimeSettingsPlan::new(&running, &running).unwrap();

        assert!(!plan.has_live_changes(&running));
        assert!(!plan.restart_required());
    }

    #[test]
    fn live_settings_do_not_require_restart() {
        let running = Config::default();

        let pending = Config {
            connections: 8,
            cache_mib: 256,
            prefetch_mib: 16,
            adaptive: !running.adaptive,
            memory_guard: !running.memory_guard,
            reserve_mib: 1024,
            ..running.clone()
        };

        let plan = RuntimeSettingsPlan::new(&running, &pending).unwrap();

        assert_eq!(plan.effective(), &pending);
        assert!(plan.has_live_changes(&running));
        assert!(!plan.restart_required());
    }

    #[test]
    fn listener_changes_require_restart() {
        let running = Config::default();

        let pending = Config {
            port: 18776,
            ..running.clone()
        };

        let plan = RuntimeSettingsPlan::new(&running, &pending).unwrap();

        assert_eq!(plan.effective().port, running.port);
        assert!(!plan.has_live_changes(&running));
        assert!(plan.restart_required());
    }

    #[test]
    fn mixed_changes_preserve_restart_only_fields() {
        let running = Config::default();

        let pending = Config {
            connections: 16,
            cache_mib: 512,
            port: 18776,
            depth: 8,
            ..running.clone()
        };

        let plan = RuntimeSettingsPlan::new(&running, &pending).unwrap();

        assert_eq!(plan.effective().connections, 16);
        assert_eq!(plan.effective().cache_mib, 512);
        assert_eq!(plan.effective().port, running.port);
        assert_eq!(plan.effective().depth, running.depth);
        assert!(plan.has_live_changes(&running));
        assert!(plan.restart_required());
    }

    #[test]
    fn active_control_limit_is_independent() {
        let running = Config {
            control_enabled: true,
            ..Config::default()
        };

        let pending = Config {
            control_connections: 8,
            ..running.clone()
        };

        let plan = RuntimeSettingsPlan::new(&running, &pending).unwrap();

        assert_eq!(plan.effective().control_connections, 8);
        assert_eq!(plan.effective().connections, running.connections);

        assert!(!plan.restart_required());
    }

    #[test]
    fn inactive_control_limit_remains_pending() {
        let running = Config {
            control_enabled: false,
            ..Config::default()
        };

        let pending = Config {
            control_connections: 8,
            ..running.clone()
        };

        let plan = RuntimeSettingsPlan::new(&running, &pending).unwrap();

        assert_eq!(
            plan.effective().control_connections,
            running.control_connections
        );

        assert!(plan.restart_required());
    }

    #[test]
    fn control_lifecycle_remains_pending() {
        let running = Config::default();

        let pending = Config {
            control_enabled: true,
            telemetry_queue_capacity: 2048,
            ..running.clone()
        };

        let plan = RuntimeSettingsPlan::new(&running, &pending).unwrap();

        assert_eq!(plan.effective(), &running);
        assert!(plan.restart_required());
    }

    #[test]
    fn invalid_pending_settings_are_rejected() {
        let running = Config::default();

        let pending = Config {
            connections: 0,
            ..running.clone()
        };

        assert!(RuntimeSettingsPlan::new(&running, &pending).is_err());
    }

    #[test]
    fn learning_mode_remains_pending() {
        let running = Config::default();

        let pending = Config {
            telemetry_mode: crate::config::TelemetryMode::DeepLearn,
            ..running.clone()
        };

        let plan = RuntimeSettingsPlan::new(&running, &pending).unwrap();

        assert_eq!(plan.effective().telemetry_mode, running.telemetry_mode);

        assert!(plan.restart_required());
    }
}

#[cfg(test)]
mod runtime_controls_tests {
    use super::*;
    use crate::cache::RamCache;
    use crate::control_server::ControlServer;
    use crate::memory_guard::MemoryGuard;
    use crate::reader::ReadEngine;

    struct Fixture {
        runtime: RuntimeControls,
        data: Arc<LegacyConnections>,
        guard: MemoryGuard,
        control: Option<ControlServer>,
    }

    impl Fixture {
        fn new(enabled: bool, available: bool) -> Self {
            let config = Config {
                control_enabled: enabled,
                memory_guard: false,
                cache_mib: 32,
                ..Config::default()
            };

            let cache = Arc::new(RamCache::new(config.cache_bytes()));

            let guard = MemoryGuard::start(
                Arc::clone(&cache),
                GuardSettings {
                    enabled: config.memory_guard,
                    configured: config.cache_bytes(),
                    reserve: u64::from(config.reserve_mib) * 1048576,
                },
            )
            .unwrap();

            let engine = Arc::new(ReadEngine::new(cache));

            let dispatcher = Arc::new(ServerDispatcher::new(config.clone(), engine).unwrap());

            let data = LegacyConnections::new(config.connections);

            let control = if available {
                Some(ControlServer::bind("127.0.0.1:0", config.control_connections).unwrap())
            } else {
                None
            };

            let runtime = RuntimeControls::new(
                dispatcher,
                Arc::clone(&data),
                control.as_ref().map(ControlServer::connection_control),
                guard.management_control(),
            );

            Self {
                runtime,
                data,
                guard,
                control,
            }
        }
    }

    #[test]
    fn applies_data_limit_without_losing_permits() {
        let f = Fixture::new(false, false);

        let permit = f.data.accept().unwrap();

        let mut pending = f.runtime.snapshot().unwrap();
        pending.connections = 8;

        let applied = f.runtime.apply(&pending).unwrap();

        assert_eq!(applied.connections, 8);
        assert_eq!(f.data.stats().limit, 8);
        assert_eq!(f.data.stats().active, 1);

        drop(permit);
    }

    #[test]
    fn applies_independent_control_limit() {
        let f = Fixture::new(true, true);

        let mut pending = f.runtime.snapshot().unwrap();
        pending.control_connections = 6;

        f.runtime.apply(&pending).unwrap();

        assert!(f.runtime.control_available());
        assert_eq!(f.control.as_ref().unwrap().stats().limit, 6);

        assert_eq!(f.data.stats().limit, 4);
    }

    #[test]
    fn unavailable_control_remains_pending() {
        let f = Fixture::new(true, false);

        let mut pending = f.runtime.snapshot().unwrap();
        pending.control_connections = 6;

        let applied = f.runtime.apply(&pending).unwrap();

        assert!(!f.runtime.control_available());
        assert_eq!(applied.control_connections, 2);
        assert_ne!(applied, pending);
    }

    #[test]
    fn applies_memory_settings_through_existing_guard() {
        let f = Fixture::new(false, false);

        let mut pending = f.runtime.snapshot().unwrap();

        pending.cache_mib = 64;
        pending.reserve_mib = 1024;
        pending.memory_guard = true;

        let applied = f.runtime.apply(&pending).unwrap();

        let settings = f.guard.settings();

        assert_eq!(applied, pending);
        assert_eq!(settings.configured, 64 * 1048576);
        assert_eq!(settings.reserve, 1024 * 1048576);
        assert!(settings.enabled);
    }

    #[test]
    fn preserves_restart_only_fields() {
        let f = Fixture::new(false, false);

        let mut pending = f.runtime.snapshot().unwrap();

        pending.connections = 16;
        pending.port = 18776;
        pending.depth = 8;

        let applied = f.runtime.apply(&pending).unwrap();

        assert_eq!(applied.connections, 16);
        assert_eq!(applied.port, 18773);
        assert_eq!(applied.depth, 5);
        assert_ne!(applied, pending);
    }

    #[test]
    fn invalid_configuration_does_not_change_runtime() {
        let f = Fixture::new(false, false);

        let before = f.runtime.snapshot().unwrap();
        let mut pending = before.clone();

        pending.connections = 0;
        pending.cache_mib = 64;

        assert!(f.runtime.apply(&pending).is_err());

        assert_eq!(f.runtime.snapshot().unwrap(), before);
        assert_eq!(f.data.stats().limit, before.connections);
        assert_eq!(f.guard.settings().configured, before.cache_bytes());
    }

    #[test]
    fn repeated_application_preserves_effective_settings() {
        let f = Fixture::new(true, true);

        let mut pending = f.runtime.snapshot().unwrap();

        pending.connections = 12;
        pending.control_connections = 4;
        pending.prefetch_mib = 16;
        pending.adaptive = false;

        assert_eq!(f.runtime.apply(&pending).unwrap(), pending);

        assert_eq!(f.runtime.apply(&pending).unwrap(), pending);

        assert_eq!(f.runtime.snapshot().unwrap(), pending);
    }
}
