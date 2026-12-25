// SPDX-License-Identifier: GPL-3.0-or-later

use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::io;
use std::net::Ipv4Addr;
use std::path::Path;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Root {
    pub path: String,
    pub alias: String,
}

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum TelemetryMode {
    #[default]
    Off,
    Learn,
    DeepLearn,
}

impl TelemetryMode {
    pub fn enabled(self) -> bool {
        self != Self::Off
    }

    pub fn deep(self) -> bool {
        self == Self::DeepLearn
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct Config {
    pub roots: Vec<Root>,
    pub bind: String,
    pub port: u16,
    pub allowed: Vec<String>,
    pub cache_mib: u32,
    pub prefetch_mib: u32,
    pub adaptive: bool,
    pub connections: u32,
    pub depth: u32,
    pub memory_guard: bool,
    pub reserve_mib: u32,
    pub control_enabled: bool,
    pub control_connections: u32,
    pub telemetry_queue_capacity: usize,
    pub telemetry_mode: TelemetryMode,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            roots: Vec::new(),
            bind: "127.0.0.1".into(),
            port: crate::protocol::DEFAULT_PORT,
            allowed: vec!["127.0.0.1".into()],
            cache_mib: 128,
            prefetch_mib: 8,
            adaptive: true,
            connections: 4,
            depth: 5,
            memory_guard: true,
            reserve_mib: 512,
            control_enabled: false,
            control_connections: crate::connections::DEFAULT_CONTROL_LIMIT,
            telemetry_queue_capacity: crate::telemetry_queue::DEFAULT_QUEUE_CAPACITY,
            telemetry_mode: TelemetryMode::Off,
        }
    }
}

pub fn valid_part(s: &str) -> bool {
    !s.is_empty()
        && s != "."
        && s != ".."
        && !s
            .chars()
            .any(|c| c < '\u{20}' || matches!(c, '/' | '\\' | ':'))
}

pub fn valid_rel(s: &str) -> bool {
    s.len() <= 4096 && s.split('/').all(valid_part)
}

pub fn skip_name(s: &str) -> bool {
    s.starts_with('.')
        || matches!(
            s.to_lowercase().as_str(),
            "saves" | "save-backups" | "savedata" | "__pycache__"
        )
}

fn private_ip(ip: Ipv4Addr) -> bool {
    ip.is_private() || ip.is_loopback() || ip.is_link_local()
}

fn invalid(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message)
}

impl Config {
    pub fn load(path: &Path) -> io::Result<Self> {
        let c = match std::fs::read(path) {
            Ok(b) => serde_json::from_slice::<Self>(&b).map_err(|e| invalid(&e.to_string()))?,
            Err(e) if e.kind() == io::ErrorKind::NotFound => Self::default(),
            Err(e) => return Err(e),
        };

        c.validate()?;
        Ok(c)
    }

    pub fn save(&self, path: &Path) -> io::Result<()> {
        use std::io::Write;
        use std::sync::atomic::{AtomicU64, Ordering};

        static NEXT_TEMP: AtomicU64 = AtomicU64::new(0);

        self.validate()?;

        let mut bytes = serde_json::to_vec_pretty(self).map_err(io::Error::other)?;
        bytes.push(b'\n');

        let parent = path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));

        std::fs::create_dir_all(parent)?;

        for _ in 0..128 {
            let id = NEXT_TEMP.fetch_add(1, Ordering::Relaxed);

            let temp = parent.join(format!(".monkey-config-{}-{}.tmp", std::process::id(), id));

            let mut options = std::fs::OpenOptions::new();

            options.write(true).create_new(true);

            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                options.mode(0o600);
            }

            let mut file = match options.open(&temp) {
                Ok(file) => file,
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                    continue;
                }
                Err(error) => return Err(error),
            };

            let written = file.write_all(&bytes).and_then(|_| file.sync_all());

            drop(file);

            let result = written.and_then(|_| crate::platform::replace_file(&temp, path));

            if result.is_err() {
                let _ = std::fs::remove_file(&temp);
            }

            return result;
        }

        Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            "Unable to allocate configuration temporary file",
        ))
    }

    pub fn validate(&self) -> io::Result<()> {
        let bind = self
            .bind
            .parse::<Ipv4Addr>()
            .map_err(|_| invalid("Invalid bind IPv4"))?;

        if !private_ip(bind) && !bind.is_unspecified() {
            return Err(invalid("Invalid bind address"));
        }

        if self.port == 0
            || self.cache_mib > 65536
            || self.prefetch_mib > 64
            || !(1..=32).contains(&self.connections)
            || !(1..=10).contains(&self.depth)
            || !(128..=32768).contains(&self.reserve_mib)
        {
            return Err(invalid("Setting out of range"));
        }

        if !(1..=crate::control_server::MAX_CONTROL_CONNECTIONS).contains(&self.control_connections)
        {
            return Err(invalid("Invalid CONTROL connection limit"));
        }

        if !(1..=crate::telemetry_queue::MAX_QUEUE_CAPACITY)
            .contains(&self.telemetry_queue_capacity)
        {
            return Err(invalid("Invalid telemetry queue capacity"));
        }

        if self.control_enabled && self.port == crate::control_server::CONTROL_PORT {
            return Err(invalid("DATA and CONTROL ports conflict"));
        }

        if self.allowed.is_empty() || self.allowed.len() > 32 || self.roots.len() > 32 {
            return Err(invalid("Invalid root or client count"));
        }

        for s in &self.allowed {
            let ip = s
                .parse::<Ipv4Addr>()
                .map_err(|_| invalid("Invalid allowed IPv4"))?;

            if !private_ip(ip) {
                return Err(invalid("Invalid allowed address"));
            }
        }

        let mut aliases = HashSet::new();
        let mut paths = HashSet::new();

        for r in &self.roots {
            if !Path::new(&r.path).is_absolute() {
                return Err(invalid("Absolute directory required"));
            }

            if !paths.insert(&r.path) {
                return Err(invalid("Duplicate root"));
            }

            if !r.alias.is_empty() && (!valid_part(&r.alias) || skip_name(&r.alias)) {
                return Err(invalid("Invalid alias"));
            }

            if !aliases.insert(r.alias.to_lowercase()) {
                return Err(invalid("Duplicate alias"));
            }
        }

        Ok(())
    }

    pub fn cache_bytes(&self) -> u64 {
        u64::from(self.cache_mib) * 1048576
    }

    pub fn prefetch_bytes(&self) -> u64 {
        u64::from(self.prefetch_mib) * 1048576
    }

    pub fn allows(&self, ip: Ipv4Addr) -> bool {
        self.allowed
            .iter()
            .any(|s| s.parse::<Ipv4Addr>().ok() == Some(ip))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn legacy_defaults() {
        let c = Config::default();
        assert_eq!(c.port, 18773);
        assert_eq!(c.cache_mib, 128);
        assert_eq!(c.prefetch_mib, 8);
        assert_eq!(c.connections, 4);
        assert_eq!(c.depth, 5);
        assert_eq!(c.reserve_mib, 512);
        assert!(c.adaptive);
        assert!(c.memory_guard);
        assert!(c.validate().is_ok());
    }

    #[test]
    fn legacy_json_roundtrip() {
        let c = Config::default();
        let json = serde_json::to_string(&c).unwrap();
        let restored: Config = serde_json::from_str(&json).unwrap();

        assert_eq!(c, restored);
    }

    #[test]
    fn partial_json_uses_defaults() {
        let c: Config = serde_json::from_str(r#"{"cache_mib":1024,"connections":8}"#).unwrap();

        assert_eq!(c.cache_mib, 1024);
        assert_eq!(c.connections, 8);
        assert_eq!(c.port, 18773);
    }

    #[test]
    fn rejects_invalid_settings() {
        let mut c = Config::default();
        c.connections = 33;
        assert!(c.validate().is_err());

        c.connections = 4;
        c.prefetch_mib = 65;
        assert!(c.validate().is_err());

        c.prefetch_mib = 8;
        c.bind = "8.8.8.8".into();
        assert!(c.validate().is_err());
    }

    #[test]
    fn relative_path_validation() {
        assert!(valid_rel("Games/Example/data.pak"));
        assert!(!valid_rel("../data.pak"));
        assert!(!valid_rel("/data.pak"));
        assert!(!valid_rel("a//b"));
        assert!(!valid_rel("a\\b"));
        assert!(!valid_rel("C:/data.pak"));
    }

    #[test]
    fn allowed_clients() {
        let mut c = Config::default();
        c.allowed = vec!["192.168.100.18".into()];

        assert!(c.allows("192.168.100.18".parse().unwrap()));

        assert!(!c.allows("192.168.100.99".parse().unwrap()));
    }

    #[test]
    fn byte_units() {
        let c = Config::default();
        assert_eq!(c.cache_bytes(), 134217728);
        assert_eq!(c.prefetch_bytes(), 8388608);
    }
}

#[cfg(test)]
mod control_config_tests {
    use super::*;

    #[test]
    fn control_defaults_are_disabled() {
        let c = Config::default();

        assert!(!c.control_enabled);
        assert_eq!(c.control_connections, 2);
        assert_eq!(c.telemetry_queue_capacity, 1024);
        assert_eq!(c.port, 18773);
        assert!(c.validate().is_ok());
    }

    #[test]
    fn legacy_config_keeps_control_disabled() {
        let c: Config = serde_json::from_str(r#"{"connections":8,"cache_mib":256}"#).unwrap();

        assert_eq!(c.connections, 8);
        assert_eq!(c.cache_mib, 256);
        assert!(!c.control_enabled);
        assert_eq!(c.control_connections, 2);
        assert_eq!(c.telemetry_queue_capacity, 1024);
        assert!(c.validate().is_ok());
    }

    #[test]
    fn control_settings_roundtrip() {
        let mut c = Config::default();

        c.control_enabled = true;
        c.control_connections = 4;
        c.telemetry_queue_capacity = 2048;

        let json = serde_json::to_string(&c).unwrap();
        let restored: Config = serde_json::from_str(&json).unwrap();

        assert_eq!(restored, c);
        assert!(restored.validate().is_ok());
    }

    #[test]
    fn control_connection_limits() {
        let mut c = Config::default();

        for limit in [1, 2, 8] {
            c.control_connections = limit;
            assert!(c.validate().is_ok());
        }

        for limit in [0, 9, u32::MAX] {
            c.control_connections = limit;
            assert!(c.validate().is_err());
        }
    }

    #[test]
    fn telemetry_queue_limits() {
        let mut c = Config::default();

        for capacity in [1, 1024, 4096] {
            c.telemetry_queue_capacity = capacity;
            assert!(c.validate().is_ok());
        }

        for capacity in [0, 4097, usize::MAX] {
            c.telemetry_queue_capacity = capacity;
            assert!(c.validate().is_err());
        }
    }

    #[test]
    fn enabled_control_rejects_port_conflict() {
        let mut c = Config::default();

        c.port = crate::control_server::CONTROL_PORT;

        assert!(!c.control_enabled);
        assert!(c.validate().is_ok());

        c.control_enabled = true;

        assert!(c.validate().is_err());

        c.port = crate::protocol::DEFAULT_PORT;

        assert!(c.validate().is_ok());
    }

    #[test]
    fn data_and_control_limits_are_independent() {
        let mut c = Config::default();

        c.control_enabled = true;
        c.connections = 32;
        c.control_connections = 1;

        assert!(c.validate().is_ok());

        c.connections = 1;
        c.control_connections = 8;

        assert!(c.validate().is_ok());
    }
}

#[cfg(test)]
mod telemetry_mode_tests {
    use super::*;

    #[test]
    fn legacy_config_defaults_off() {
        let c: Config = serde_json::from_str("{}").unwrap();
        assert_eq!(c.telemetry_mode, TelemetryMode::Off);
    }

    #[test]
    fn mode_properties() {
        assert!(!TelemetryMode::Off.enabled());
        assert!(TelemetryMode::Learn.enabled());
        assert!(TelemetryMode::DeepLearn.enabled());
        assert!(!TelemetryMode::Off.deep());
        assert!(!TelemetryMode::Learn.deep());
        assert!(TelemetryMode::DeepLearn.deep());
    }

    #[test]
    fn all_modes_roundtrip() {
        for (mode, name) in [
            (TelemetryMode::Off, "off"),
            (TelemetryMode::Learn, "learn"),
            (TelemetryMode::DeepLearn, "deep_learn"),
        ] {
            let c = Config {
                telemetry_mode: mode,
                ..Config::default()
            };

            let json = serde_json::to_value(&c).unwrap();
            assert_eq!(json["telemetry_mode"], name);

            let restored: Config = serde_json::from_value(json).unwrap();

            assert_eq!(restored, c);
        }
    }

    #[test]
    fn unknown_mode_rejected() {
        assert!(serde_json::from_str::<Config>(r#"{"telemetry_mode":"unknown"}"#).is_err());
    }
}

#[cfg(test)]
mod persistence_tests {
    use super::*;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};

    static NEXT: AtomicU64 = AtomicU64::new(0);

    struct Fixture(PathBuf);

    impl Fixture {
        fn new() -> Self {
            loop {
                let id = NEXT.fetch_add(1, Ordering::Relaxed);

                let path = std::env::temp_dir().join(format!(
                    "monkey-config-test-{}-{}",
                    std::process::id(),
                    id
                ));

                match std::fs::create_dir(&path) {
                    Ok(()) => return Self(path),
                    Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                        continue;
                    }
                    Err(error) => panic!("{error}"),
                }
            }
        }

        fn config(&self) -> PathBuf {
            self.0.join("monkey-server.json")
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn saves_and_loads_configuration() {
        let t = Fixture::new();
        let c = Config::default();

        c.save(&t.config()).unwrap();

        assert_eq!(Config::load(&t.config()).unwrap(), c);
    }

    #[test]
    fn replaces_existing_configuration() {
        let t = Fixture::new();
        let mut c = Config::default();

        c.save(&t.config()).unwrap();

        c.cache_mib = 1024;
        c.connections = 8;
        c.control_enabled = true;
        c.telemetry_mode = TelemetryMode::DeepLearn;

        c.save(&t.config()).unwrap();

        assert_eq!(Config::load(&t.config()).unwrap(), c);
        assert_eq!(std::fs::read_dir(&t.0).unwrap().count(), 1);
    }

    #[test]
    fn invalid_settings_preserve_existing_file() {
        let t = Fixture::new();
        let mut c = Config::default();

        c.save(&t.config()).unwrap();

        let original = std::fs::read(t.config()).unwrap();

        c.connections = 33;

        assert!(c.save(&t.config()).is_err());
        assert_eq!(std::fs::read(t.config()).unwrap(), original);
    }

    #[test]
    fn invalid_settings_do_not_create_file() {
        let t = Fixture::new();

        let c = Config {
            connections: 0,
            ..Config::default()
        };

        assert!(c.save(&t.config()).is_err());
        assert!(!t.config().exists());
    }

    #[test]
    fn creates_missing_parent_directories() {
        let t = Fixture::new();
        let path = t.0.join("nested/settings/server.json");

        let c = Config::default();

        c.save(&path).unwrap();

        assert_eq!(Config::load(&path).unwrap(), c);
    }

    #[test]
    fn failed_replacement_removes_temporary_file() {
        let t = Fixture::new();

        std::fs::create_dir(t.config()).unwrap();

        assert!(Config::default().save(&t.config()).is_err());
        assert!(t.config().is_dir());
        assert_eq!(std::fs::read_dir(&t.0).unwrap().count(), 1);
    }

    #[test]
    fn saved_configuration_is_readable_json() {
        let t = Fixture::new();

        Config::default().save(&t.config()).unwrap();

        let bytes = std::fs::read(t.config()).unwrap();
        let value: serde_json::Value = serde_json::from_slice(&bytes).unwrap();

        assert_eq!(value["port"], 18773);
        assert_eq!(value["control_enabled"], false);
        assert_eq!(value["telemetry_mode"], "off");
        assert_eq!(bytes.last(), Some(&b'\n'));
    }
}
