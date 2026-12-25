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

pub struct ManagementSettings {
    path: PathBuf,
    pending: Mutex<Config>,
}

impl ManagementSettings {
    pub fn new(path: PathBuf, config: Config) -> io::Result<Self> {
        config.validate()?;

        Ok(Self {
            path,
            pending: Mutex::new(config),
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
            return Ok(false);
        }

        // Publish settings only after successful persistence.
        candidate.save(&self.path)?;

        *pending = candidate;

        Ok(true)
    }

    pub fn restart_required(&self, running: &Config) -> io::Result<bool> {
        Ok(self.snapshot()? != *running)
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
