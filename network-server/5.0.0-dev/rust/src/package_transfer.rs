// SPDX-License-Identifier: GPL-3.0-or-later

use crate::catalogue::{Row, open_row, verify_row};
use crate::platform::read_at;
use crate::protocol::MAX_PAYLOAD;

use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::io;

pub fn enabled() -> bool {
    std::env::var("MONKEY_PACKAGE_READ").is_ok_and(|value| value == "1")
}

pub fn transfer_id(root: &str, path: &str, revision: &str) -> String {
    let mut hash = Sha256::new();

    hash.update(root.as_bytes());
    hash.update([0u8]);
    hash.update(path.as_bytes());
    hash.update([0u8]);
    hash.update(revision.as_bytes());

    format!("{:x}", hash.finalize())
}

fn invalid() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, "Invalid package transfer")
}

#[derive(Debug, Default)]
pub struct TransferRegistry {
    rows: BTreeMap<String, Row>,
}

impl TransferRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn admit(&mut self, row: Row, title_id: &str, allow: bool) -> Option<String> {
        if !allow || title_id.is_empty() || row.revision.is_empty() {
            return None;
        }

        let root = row.root.to_str()?;

        let token = transfer_id(root, &row.path, &row.revision);

        self.rows.insert(token.clone(), row);

        Some(token)
    }

    pub fn len(&self) -> usize {
        self.rows.len()
    }

    pub fn is_empty(&self) -> bool {
        self.rows.is_empty()
    }

    pub fn lookup(&self, token: &str) -> Option<&Row> {
        if token.len() != 64 {
            return None;
        }

        self.rows.get(token)
    }

    pub fn read_range(
        &self,
        token: &str,
        offset: u64,
        length: u32,
        allow: bool,
    ) -> io::Result<(Vec<u8>, u64)> {
        if !allow || length == 0 || length as usize > MAX_PAYLOAD {
            return Err(invalid());
        }

        let row = self.lookup(token).ok_or_else(invalid)?;

        if row.size == 0 || offset >= row.size || u64::from(length) > row.size - offset {
            return Err(invalid());
        }

        let file = open_row(row)?;

        let mut bytes = vec![0u8; length as usize];

        read_at(&file, &mut bytes, offset)?;

        verify_row(row, &file)?;

        Ok((bytes, row.size))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::platform::identity;
    use std::fs;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};

    static NEXT: AtomicU64 = AtomicU64::new(0);

    struct Fixture(PathBuf);

    impl Fixture {
        fn new() -> Self {
            let path = std::env::temp_dir().join(format!(
                "monkey-pkg-transfer-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));

            fs::create_dir(&path).unwrap();

            fs::write(path.join("fixture.pkg"), b"0123456789ABCDEF").unwrap();

            Self(path)
        }

        fn row(&self) -> Row {
            let file = fs::File::open(self.0.join("fixture.pkg")).unwrap();

            let st = file.metadata().unwrap();

            Row {
                path: "fixture.pkg".into(),
                size: st.len(),
                suffix: ".pkg".into(),
                revision: identity(&file, &st).unwrap(),
                root: self.0.clone(),
                rel: "fixture.pkg".into(),
            }
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn deterministic_sha256() {
        let a = transfer_id("/library", "file.pkg", "revision");

        let b = transfer_id("/library", "file.pkg", "revision");

        assert_eq!(a, b);
        assert_eq!(a.len(), 64);

        assert!(
            a.bytes()
                .all(|b| { b.is_ascii_digit() || (b'a'..=b'f').contains(&b) })
        );
    }

    #[test]
    fn sha256_reference_vector() {
        assert_eq!(
            transfer_id("", "", ""),
            "96a296d224f285c67bee93c30f8a309157f0daa35dc5b87e410b78630a09cfc7"
        );
    }

    #[test]
    fn revision_changes_token() {
        assert_ne!(
            transfer_id("/root", "file.pkg", "r1"),
            transfer_id("/root", "file.pkg", "r2")
        );
    }

    #[test]
    fn root_and_path_change_token() {
        let a = transfer_id("/a", "file.pkg", "r1");

        assert_ne!(a, transfer_id("/b", "file.pkg", "r1"));

        assert_ne!(a, transfer_id("/a", "other.pkg", "r1"));
    }

    #[test]
    fn disabled_admission() {
        let t = Fixture::new();
        let mut registry = TransferRegistry::new();

        assert!(registry.admit(t.row(), "PPSA12345", false).is_none());

        assert!(registry.is_empty());
    }

    #[test]
    fn unknown_title_not_admitted() {
        let t = Fixture::new();
        let mut registry = TransferRegistry::new();

        assert!(registry.admit(t.row(), "", true).is_none());

        assert!(registry.is_empty());
    }

    #[test]
    fn exact_range_read() {
        let t = Fixture::new();
        let mut registry = TransferRegistry::new();

        let token = registry.admit(t.row(), "PPSA12345", true).unwrap();

        let (bytes, size) = registry.read_range(&token, 4, 6, true).unwrap();

        assert_eq!(bytes, b"456789");
        assert_eq!(size, 16);
        assert_eq!(registry.len(), 1);
    }

    #[test]
    fn invalid_ranges_rejected() {
        let t = Fixture::new();
        let mut registry = TransferRegistry::new();

        let token = registry.admit(t.row(), "PPSA12345", true).unwrap();

        for (offset, length) in [
            (0, 0),
            (16, 1),
            (15, 2),
            (u64::MAX, 1),
            (0, MAX_PAYLOAD as u32 + 1),
        ] {
            assert!(registry.read_range(&token, offset, length, true).is_err());
        }
    }

    #[test]
    fn path_and_unknown_token_rejected() {
        let registry = TransferRegistry::new();

        for key in ["fixture.pkg".to_owned(), "a".repeat(64)] {
            assert!(registry.read_range(&key, 0, 1, true).is_err());
        }
    }

    #[test]
    fn disabled_read_rejected() {
        let t = Fixture::new();
        let mut registry = TransferRegistry::new();

        let token = registry.admit(t.row(), "PPSA12345", true).unwrap();

        assert!(registry.read_range(&token, 0, 1, false).is_err());
    }

    #[test]
    fn changed_file_rejected() {
        let t = Fixture::new();
        let mut registry = TransferRegistry::new();

        let token = registry.admit(t.row(), "PPSA12345", true).unwrap();

        fs::write(t.0.join("fixture.pkg"), b"changed file contents").unwrap();

        assert!(registry.read_range(&token, 0, 1, true).is_err());
    }
}
