// SPDX-License-Identifier: GPL-3.0-or-later

use crate::catalogue::Row;
use crate::config::{Config, Root, skip_name, valid_part, valid_rel};
use crate::package_metadata::inspect;
use crate::package_transfer::{TransferRegistry, enabled};
use crate::platform::{check_root, identity, safe_open};
use crate::protocol::MAX_PAYLOAD;

use serde::Serialize;
use std::collections::BTreeSet;
use std::fs;
use std::io;
use std::path::Path;

pub const MAX_PACKAGES: usize = 4096;

#[derive(Debug, Clone, Serialize)]
pub struct PackageInfo {
    pub path: String,
    pub size: u64,
    pub header: String,

    #[serde(skip_serializing_if = "String::is_empty")]
    pub title_id: String,

    #[serde(skip_serializing_if = "String::is_empty")]
    pub transfer: String,

    #[serde(skip)]
    pub(crate) row: Option<Row>,
}

#[derive(Debug, Default, Serialize)]
pub struct PackageCatalogue {
    pub items: Vec<PackageInfo>,
    pub truncated: bool,
    pub skipped: usize,
}

fn join(parent: &str, name: &str) -> String {
    if parent.is_empty() {
        name.to_owned()
    } else {
        format!("{parent}/{name}")
    }
}

fn unsafe_entry(st: &fs::Metadata) -> bool {
    if st.file_type().is_symlink() {
        return true;
    }

    #[cfg(target_os = "windows")]
    {
        use std::os::windows::fs::MetadataExt;

        if st.file_attributes() & 0x400 != 0 {
            return true;
        }
    }

    false
}

pub(crate) fn package_extension(name: &str) -> bool {
    Path::new(name)
        .extension()
        .and_then(|s| s.to_str())
        .is_some_and(|s| s.eq_ignore_ascii_case("pkg") || s.eq_ignore_ascii_case("fpkg"))
}

impl PackageCatalogue {
    pub(crate) fn consider(&mut self, export: &Root, rel: &str, aliases: &BTreeSet<String>) {
        if self.items.len() + self.skipped >= MAX_PACKAGES {
            self.truncated = true;
            return;
        }

        let first = rel.split('/').next().unwrap_or_default().to_lowercase();

        if export.alias.is_empty() && aliases.contains(&first) {
            self.skipped += 1;
            return;
        }

        let path = join(&export.alias, rel);

        if !valid_rel(&path) {
            self.skipped += 1;
            return;
        }

        let file = match safe_open(Path::new(&export.path), rel) {
            Ok(file) => file,

            Err(_) => {
                self.skipped += 1;
                return;
            }
        };

        let st = match file.metadata() {
            Ok(st) if st.is_file() => st,

            _ => {
                self.skipped += 1;
                return;
            }
        };

        let size = st.len();
        let metadata = inspect(&file, size);

        let row = if enabled() && !metadata.title_id.is_empty() {
            identity(&file, &st).ok().map(|revision| Row {
                path: path.clone(),
                size,
                suffix: Path::new(rel)
                    .extension()
                    .and_then(|v| v.to_str())
                    .map(|v| format!(".{}", v.to_lowercase()))
                    .unwrap_or_default(),
                revision,
                root: Path::new(&export.path).to_path_buf(),
                rel: rel.to_owned(),
            })
        } else {
            None
        };

        self.items.push(PackageInfo {
            path,
            size,
            header: metadata.header,
            title_id: metadata.title_id,
            transfer: String::new(),
            row,
        });
    }

    fn walk(
        &mut self,
        export: &Root,
        dir: &str,
        depth: u32,
        max_depth: u32,
        aliases: &BTreeSet<String>,
    ) -> io::Result<()> {
        let root = Path::new(&export.path);

        let mut entries = fs::read_dir(root.join(dir))?.collect::<io::Result<Vec<_>>>()?;

        entries.sort_by_key(|e| e.file_name());

        for entry in entries {
            let Ok(name) = entry.file_name().into_string() else {
                continue;
            };

            if !valid_part(&name) || skip_name(&name) {
                continue;
            }

            let st = fs::symlink_metadata(entry.path())?;

            if unsafe_entry(&st) {
                continue;
            }

            let rel = join(dir, &name);

            if st.is_dir() {
                if depth < max_depth {
                    self.walk(export, &rel, depth + 1, max_depth, aliases)?;
                }
            } else if st.is_file() && package_extension(&name) {
                self.consider(export, &rel, aliases);
            }
        }

        Ok(())
    }

    pub fn scan(config: &Config) -> io::Result<Self> {
        config.validate()?;

        let aliases: BTreeSet<String> = config
            .roots
            .iter()
            .filter(|r| !r.alias.is_empty())
            .map(|r| r.alias.to_lowercase())
            .collect();

        let mut result = Self::default();

        for export in &config.roots {
            check_root(Path::new(&export.path))?;

            result.walk(export, "", 0, config.depth, &aliases)?;
        }

        Ok(result)
    }

    pub fn build_transfers(&mut self, allow: bool) -> io::Result<(Vec<u8>, TransferRegistry)> {
        let mut registry = TransferRegistry::new();

        for item in &mut self.items {
            item.transfer.clear();

            if let Some(row) = item.row.clone() {
                if let Some(token) = registry.admit(row, &item.title_id, allow) {
                    item.transfer = token;
                }
            }
        }

        // Encoding may truncate the package list.
        let encoded = self.encode()?;

        // Rebuild from the final published list only.
        let mut published = TransferRegistry::new();

        for item in &self.items {
            if !item.transfer.is_empty() {
                if let Some(row) = item.row.clone() {
                    published.admit(row, &item.title_id, allow);
                }
            }
        }

        Ok((encoded, published))
    }

    pub fn encode(&mut self) -> io::Result<Vec<u8>> {
        loop {
            let bytes = serde_json::to_vec(self).map_err(io::Error::other)?;

            if bytes.len() <= MAX_PAYLOAD {
                return Ok(bytes);
            }

            if self.items.is_empty() {
                return Err(io::Error::other("Package catalogue overflow"));
            }

            self.items.truncate(self.items.len() / 2);

            self.truncated = true;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::catalogue::Catalogue;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};

    static NEXT: AtomicU64 = AtomicU64::new(0);

    struct Fixture(PathBuf);

    impl Fixture {
        fn new() -> Self {
            let path = std::env::temp_dir().join(format!(
                "monkey-pkg-cat-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));

            fs::create_dir(&path).unwrap();

            Self(path)
        }

        fn write(&self, name: &str, data: &[u8]) {
            let path = self.0.join(name);

            fs::create_dir_all(path.parent().unwrap()).unwrap();

            fs::write(path, data).unwrap();
        }

        fn config(&self, alias: &str) -> Config {
            Config {
                roots: vec![Root {
                    path: self.0.to_string_lossy().into_owned(),

                    alias: alias.into(),
                }],
                depth: 1,
                ..Config::default()
            }
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn cnt() -> Vec<u8> {
        let mut data = vec![0u8; 100];

        data[..4].copy_from_slice(b"\x7fCNT");

        let id = b"UP0001-PPSA12345_00-TEST";

        data[64..64 + id.len()].copy_from_slice(id);

        data
    }

    #[test]
    fn standalone_packages() {
        let t = Fixture::new();

        t.write("file.FPKG", &cnt());
        t.write("A/game.pkg", &cnt());
        t.write("A/bad.pkg", b"unknown");
        t.write("A/deep/skip.pkg", &cnt());
        t.write(".hidden.pkg", &cnt());
        t.write("saves/skip.pkg", &cnt());
        t.write("ordinary.bin", &cnt());

        let config = t.config("USB");

        let cat = PackageCatalogue::scan(&config).unwrap();

        assert_eq!(cat.items.len(), 3);

        assert!(cat.items.iter().any(|v| {
            v.path == "USB/file.FPKG" && v.header == "CNT" && v.title_id == "PPSA12345"
        }));

        assert!(cat.items.iter().any(|v| {
            v.path == "USB/A/bad.pkg" && v.header == "unknown" && v.title_id.is_empty()
        }));

        let legacy = Catalogue::scan(&config).unwrap();

        assert_eq!(legacy.file_count(), 0);
        assert_eq!(legacy.json(), b"[]");
    }

    #[test]
    fn empty_catalogue_wire_format() {
        let mut cat = PackageCatalogue::default();

        let bytes = cat.encode().unwrap();

        let v: serde_json::Value = serde_json::from_slice(&bytes).unwrap();

        assert_eq!(v["items"], serde_json::json!([]));
        assert_eq!(v["truncated"], false);
        assert_eq!(v["skipped"], 0);
    }

    #[test]
    fn alias_collision_rejected() {
        let t = Fixture::new();
        let other = Fixture::new();

        t.write("USB/game.pkg", &cnt());

        let mut config = t.config("");

        config.roots.push(Root {
            path: other.0.to_string_lossy().into_owned(),

            alias: "usb".into(),
        });

        let cat = PackageCatalogue::scan(&config).unwrap();

        assert!(cat.items.is_empty());
        assert_eq!(cat.skipped, 1);
    }

    #[test]
    fn bounded_package_count() {
        let t = Fixture::new();

        let config = t.config("");

        let mut cat = PackageCatalogue {
            skipped: MAX_PACKAGES,
            ..PackageCatalogue::default()
        };

        cat.consider(&config.roots[0], "game.pkg", &BTreeSet::new());

        assert!(cat.truncated);
        assert!(cat.items.is_empty());
    }

    #[test]
    fn transfer_registry_matches_published_catalogue() {
        let mut cat = PackageCatalogue::default();

        for i in 0..MAX_PACKAGES {
            let path = format!("{i}/{}.pkg", "x".repeat(2000));

            cat.items.push(PackageInfo {
                path: path.clone(),
                size: 100,
                header: "CNT".into(),
                title_id: "PPSA12345".into(),
                transfer: String::new(),
                row: Some(Row {
                    path: path.clone(),
                    size: 100,
                    suffix: ".pkg".into(),
                    revision: format!("revision-{i}"),
                    root: PathBuf::from("/library"),
                    rel: path,
                }),
            });
        }

        let (encoded, registry) = cat.build_transfers(true).unwrap();

        assert!(encoded.len() <= MAX_PAYLOAD);
        assert!(cat.truncated);
        assert_eq!(registry.len(), cat.items.len());

        for item in &cat.items {
            assert_eq!(item.transfer.len(), 64);
            assert!(registry.lookup(&item.transfer).is_some());
        }
    }

    #[test]
    fn disabled_transfers_omitted() {
        let mut cat = PackageCatalogue::default();

        cat.items.push(PackageInfo {
            path: "fixture.pkg".into(),
            size: 100,
            header: "CNT".into(),
            title_id: "PPSA12345".into(),
            transfer: String::new(),
            row: Some(Row {
                path: "fixture.pkg".into(),
                size: 100,
                suffix: ".pkg".into(),
                revision: "r1".into(),
                root: PathBuf::from("/library"),
                rel: "fixture.pkg".into(),
            }),
        });

        let (encoded, registry) = cat.build_transfers(false).unwrap();

        assert!(registry.is_empty());

        let value: serde_json::Value = serde_json::from_slice(&encoded).unwrap();

        assert!(value["items"][0].get("transfer").is_none());

        assert!(value["items"][0].get("row").is_none());
    }

    #[test]
    fn bounded_json_size() {
        let mut cat = PackageCatalogue::default();

        for i in 0..MAX_PACKAGES {
            cat.items.push(PackageInfo {
                path: format!("{i}/{}.pkg", "x".repeat(2000)),
                size: 100,
                header: "CNT".into(),
                title_id: "PPSA12345".into(),
                transfer: String::new(),
                row: None,
            });
        }

        let bytes = cat.encode().unwrap();

        assert!(bytes.len() <= MAX_PAYLOAD);
        assert!(cat.truncated);
        assert!(cat.items.len() < MAX_PACKAGES);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn symlink_not_catalogued() {
        let t = Fixture::new();

        t.write("game.pkg", &cnt());

        std::os::unix::fs::symlink(t.0.join("game.pkg"), t.0.join("alias.pkg")).unwrap();

        let cat = PackageCatalogue::scan(&t.config("")).unwrap();

        assert_eq!(cat.items.len(), 1);
        assert_eq!(cat.items[0].path, "game.pkg");
    }
}
