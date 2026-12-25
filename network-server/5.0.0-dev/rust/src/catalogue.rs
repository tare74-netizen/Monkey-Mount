// SPDX-License-Identifier: GPL-3.0-or-later

use crate::config::{Config, Root, skip_name, valid_part, valid_rel};
use crate::platform::{check_root, identity, safe_open};
use serde::Serialize;
use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io;
use std::path::{Path, PathBuf};

const MAX_CATALOGUE: usize = 4 * 1024 * 1024;

#[derive(Debug, Clone, Serialize)]
pub struct Row {
    pub path: String,
    pub size: u64,
    pub suffix: String,
    pub revision: String,

    #[serde(skip)]
    pub root: PathBuf,

    #[serde(skip)]
    pub rel: String,
}

#[derive(Debug)]
pub struct Catalogue {
    rows: BTreeMap<String, Row>,
    encoded: Vec<u8>,
    games: usize,
}

fn invalid(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

fn join_rel(parent: &str, name: &str) -> String {
    if parent.is_empty() {
        name.to_owned()
    } else {
        format!("{parent}/{name}")
    }
}

fn regular(root: &Path, rel: &str) -> bool {
    safe_open(root, rel).is_ok()
}

fn recognized(root: &Path, rel: &str) -> bool {
    regular(root, &join_rel(rel, "eboot.bin"))
        && regular(root, &join_rel(rel, "sce_sys/param.json"))
        && (regular(root, &join_rel(rel, "ampr_zstd.index"))
            || regular(root, &join_rel(rel, "ampr_assets.index")))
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

fn entries(root: &Path, rel: &str) -> io::Result<Vec<(String, fs::Metadata)>> {
    let mut result = Vec::new();

    for entry in fs::read_dir(root.join(rel))? {
        let entry = entry?;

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

        result.push((name, st));
    }

    result.sort_by(|a, b| a.0.cmp(&b.0));

    Ok(result)
}

fn add_file(export: &Root, rel: &str, rows: &mut BTreeMap<String, Row>) -> io::Result<()> {
    if !valid_rel(rel) {
        return Err(invalid("Invalid catalogue path"));
    }

    let root = Path::new(&export.path);
    let file = safe_open(root, rel)?;
    let st = file.metadata()?;

    let revision = identity(&file, &st)?;

    let suffix = Path::new(rel)
        .extension()
        .and_then(|s| s.to_str())
        .map(|s| format!(".{}", s.to_lowercase()))
        .unwrap_or_default();

    let path = join_rel(&export.alias, rel);

    if !valid_rel(&path) {
        return Err(invalid("Invalid exported path"));
    }

    let row = Row {
        path: path.clone(),
        size: st.len(),
        suffix,
        revision,
        root: root.to_path_buf(),
        rel: rel.to_owned(),
    };

    if rows.contains_key(&path) {
        return Err(invalid("Catalogue path collision"));
    }

    rows.insert(path, row);

    Ok(())
}

fn collect_game(export: &Root, rel: &str, rows: &mut BTreeMap<String, Row>) -> io::Result<()> {
    let root = Path::new(&export.path);
    let mut pending = vec![rel.to_owned()];

    while let Some(dir) = pending.pop() {
        for (name, st) in entries(root, &dir)? {
            let child = join_rel(&dir, &name);

            if !valid_rel(&child) {
                continue;
            }

            if st.is_dir() {
                pending.push(child);
            } else if st.is_file() {
                add_file(export, &child, rows)?;
            }
        }
    }

    Ok(())
}

fn scan_root(export: &Root, max_depth: u32, rows: &mut BTreeMap<String, Row>) -> io::Result<usize> {
    let root = Path::new(&export.path);

    check_root(root)?;

    let mut games = 0usize;
    let mut pending = vec![(String::new(), 0u32)];

    while let Some((dir, depth)) = pending.pop() {
        if recognized(root, &dir) {
            collect_game(export, &dir, rows)?;
            games += 1;
            continue;
        }

        if depth >= max_depth {
            continue;
        }

        for (name, st) in entries(root, &dir)? {
            if st.is_dir() {
                pending.push((join_rel(&dir, &name), depth + 1));
            }
        }
    }

    Ok(games)
}

impl Catalogue {
    pub fn scan(config: &Config) -> io::Result<Self> {
        config.validate()?;

        let mut rows = BTreeMap::new();
        let mut games = 0usize;

        for export in &config.roots {
            games += scan_root(export, config.depth, &mut rows)?;
        }

        let ordered: Vec<&Row> = rows.values().collect();

        let encoded = serde_json::to_vec(&ordered).map_err(io::Error::other)?;

        if encoded.len() > MAX_CATALOGUE {
            return Err(invalid("Catalogue exceeds 4 MiB"));
        }

        Ok(Self {
            rows,
            encoded,
            games,
        })
    }

    pub fn lookup(&self, path: &str) -> Option<&Row> {
        if !valid_rel(path) {
            return None;
        }

        self.rows.get(path)
    }

    pub fn json(&self) -> &[u8] {
        &self.encoded
    }

    pub fn file_count(&self) -> usize {
        self.rows.len()
    }

    pub fn game_count(&self) -> usize {
        self.games
    }
}

pub fn verify_row(row: &Row, file: &File) -> io::Result<()> {
    let st = file.metadata()?;

    if st.len() != row.size || identity(file, &st)? != row.revision {
        return Err(invalid("File revision changed"));
    }

    Ok(())
}

pub fn open_row(row: &Row) -> io::Result<File> {
    let file = safe_open(&row.root, &row.rel)?;

    verify_row(row, &file)?;

    Ok(file)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    static NEXT: AtomicU64 = AtomicU64::new(0);

    struct Fixture(PathBuf);

    impl Fixture {
        fn new() -> Self {
            let path = std::env::temp_dir().join(format!(
                "monkey-catalogue-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));

            fs::create_dir(&path).unwrap();

            Self(path)
        }

        fn game(&self, name: &str) {
            let path = self.0.join(name);

            fs::create_dir_all(path.join("sce_sys")).unwrap();

            fs::write(path.join("eboot.bin"), b"fixture").unwrap();

            fs::write(path.join("ampr_zstd.index"), b"index").unwrap();

            fs::write(path.join("sce_sys/param.json"), b"{}").unwrap();

            fs::write(path.join("data.pak"), b"0123456789").unwrap();
        }

        fn config(&self, alias: &str) -> Config {
            Config {
                roots: vec![Root {
                    path: self.0.to_string_lossy().into_owned(),
                    alias: alias.into(),
                }],
                ..Config::default()
            }
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn empty_catalogue() {
        let cat = Catalogue::scan(&Config::default()).unwrap();

        assert_eq!(cat.json(), b"[]");
        assert_eq!(cat.game_count(), 0);
    }

    #[test]
    fn recognizes_game() {
        let t = Fixture::new();

        t.game("Example");

        let cat = Catalogue::scan(&t.config("")).unwrap();

        assert_eq!(cat.game_count(), 1);
        assert_eq!(cat.file_count(), 4);

        let row = cat.lookup("Example/data.pak").unwrap();

        assert_eq!(row.size, 10);
        assert_eq!(row.suffix, ".pak");

        assert!(open_row(row).is_ok());
    }

    #[test]
    fn recognizes_export_root() {
        let t = Fixture::new();

        t.game("");

        let cat = Catalogue::scan(&t.config("")).unwrap();

        assert!(cat.lookup("data.pak").is_some());
        assert_eq!(cat.game_count(), 1);
    }

    #[test]
    fn export_alias() {
        let t = Fixture::new();

        t.game("Example");

        let cat = Catalogue::scan(&t.config("Library")).unwrap();

        assert!(cat.lookup("Library/Example/data.pak").is_some());

        assert!(cat.lookup("Example/data.pak").is_none());
    }

    #[test]
    fn ignores_save_directories() {
        let t = Fixture::new();

        t.game("Example");
        t.game("savedata");

        let cat = Catalogue::scan(&t.config("")).unwrap();

        assert_eq!(cat.game_count(), 1);
    }

    #[test]
    fn changed_revision_rejected() {
        let t = Fixture::new();

        t.game("Example");

        let cat = Catalogue::scan(&t.config("")).unwrap();

        let row = cat.lookup("Example/data.pak").unwrap();

        fs::write(t.0.join("Example/data.pak"), b"changed content").unwrap();

        assert!(open_row(row).is_err());
    }

    #[test]
    fn json_does_not_expose_local_paths() {
        let t = Fixture::new();

        t.game("Example");

        let cat = Catalogue::scan(&t.config("")).unwrap();

        let rows: serde_json::Value = serde_json::from_slice(cat.json()).unwrap();

        for row in rows.as_array().unwrap() {
            assert!(row.get("root").is_none());
            assert!(row.get("rel").is_none());
            assert!(row.get("revision").is_some());
        }
    }
}
