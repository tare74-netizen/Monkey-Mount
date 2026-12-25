// SPDX-License-Identifier: GPL-3.0-or-later

use crate::platform::read_at;
use serde::{Deserialize, Serialize};
use std::fs::File;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PackageMetadata {
    pub header: String,

    #[serde(skip_serializing_if = "String::is_empty")]
    pub title_id: String,
}

impl Default for PackageMetadata {
    fn default() -> Self {
        Self {
            header: "unknown".into(),
            title_id: String::new(),
        }
    }
}

fn valid_prefix(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

fn title_id(content: &[u8]) -> Option<String> {
    let end = content
        .iter()
        .position(|&b| b == 0)
        .unwrap_or(content.len());

    let content = &content[..end];

    let dash = content.iter().position(|&b| b == b'-')?;

    if !content[..dash].iter().copied().all(valid_prefix) {
        return None;
    }

    let rest = &content[dash + 1..];

    if rest.len() < 9 {
        return None;
    }

    if &rest[..4] != b"PPSA" && &rest[..4] != b"CUSA" {
        return None;
    }

    if !rest[4..9].iter().all(u8::is_ascii_digit) {
        return None;
    }

    let suffix = &rest[9..];

    if !suffix.is_empty() {
        if suffix[0] != b'_' && suffix[0] != b'-' {
            return None;
        }

        if !suffix.iter().copied().all(|b| valid_prefix(b) || b == b'-') {
            return None;
        }
    }

    String::from_utf8(rest[..9].to_vec()).ok()
}

pub fn inspect(file: &File, size: u64) -> PackageMetadata {
    let mut result = PackageMetadata::default();

    let mut magic = [0u8; 4];

    if size < 4 || read_at(file, &mut magic, 0).is_err() {
        return result;
    }

    let offset = match &magic {
        b"\x7fLIH" => {
            result.header = "LIH".into();
            return result;
        }

        b"\x7fCNT" => 0,

        b"\x7fFIH" => {
            let mut field = [0u8; 8];

            if size < 0x60 || read_at(file, &mut field, 0x58).is_err() {
                return result;
            }

            let offset = u64::from_le_bytes(field);

            if offset < 0x60 {
                return result;
            }

            offset
        }

        _ => return result,
    };

    let mut header = [0u8; 100];

    if size < header.len() as u64 || offset > size - header.len() as u64 {
        return result;
    }

    if read_at(file, &mut header, offset).is_err() || &header[..4] != b"\x7fCNT" {
        return result;
    }

    result.header = if &magic == b"\x7fFIH" {
        "FIH".into()
    } else {
        "CNT".into()
    };

    result.title_id = title_id(&header[64..]).unwrap_or_default();

    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};

    static NEXT: AtomicU64 = AtomicU64::new(0);

    struct Fixture(PathBuf);

    impl Fixture {
        fn new(data: &[u8]) -> Self {
            let path = std::env::temp_dir().join(format!(
                "monkey-pkg-meta-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));

            fs::write(&path, data).unwrap();

            Self(path)
        }

        fn inspect(&self) -> PackageMetadata {
            let file = File::open(&self.0).unwrap();
            let size = file.metadata().unwrap().len();

            inspect(&file, size)
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = fs::remove_file(&self.0);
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
    fn cnt_metadata() {
        let fixture = Fixture::new(&cnt());
        let meta = fixture.inspect();

        assert_eq!(meta.header, "CNT");
        assert_eq!(meta.title_id, "PPSA12345");
    }

    #[test]
    fn fih_metadata() {
        let mut data = vec![0u8; 96];

        data[..4].copy_from_slice(b"\x7fFIH");

        data[88..96].copy_from_slice(&96u64.to_le_bytes());

        data.extend_from_slice(&cnt());

        let fixture = Fixture::new(&data);
        let meta = fixture.inspect();

        assert_eq!(meta.header, "FIH");
        assert_eq!(meta.title_id, "PPSA12345");
    }

    #[test]
    fn lih_has_no_guessed_title() {
        let fixture = Fixture::new(b"\x7fLIH");

        let meta = fixture.inspect();

        assert_eq!(meta.header, "LIH");
        assert!(meta.title_id.is_empty());
    }

    #[test]
    fn unknown_and_short_headers() {
        for data in [
            &b""[..],
            &b"ABC"[..],
            &b"\x7fCNT"[..],
            &b"\x7fFIH"[..],
            &b"UNKNOWN"[..],
        ] {
            let fixture = Fixture::new(data);

            assert_eq!(fixture.inspect(), PackageMetadata::default());
        }
    }

    #[test]
    fn invalid_fih_offsets() {
        for offset in [0u64, 95, 96, u64::MAX] {
            let mut data = vec![0u8; 96];

            data[..4].copy_from_slice(b"\x7fFIH");

            data[88..96].copy_from_slice(&offset.to_le_bytes());

            let fixture = Fixture::new(&data);

            assert_eq!(fixture.inspect(), PackageMetadata::default());
        }
    }

    #[test]
    fn legacy_title_pattern() {
        for (content, expected) in [
            ("UP0001-PPSA12345_00-TEST", "PPSA12345"),
            ("EP0001-CUSA12345", "CUSA12345"),
            ("-PPSA12345", "PPSA12345"),
            ("A_B-CUSA00001-X", "CUSA00001"),
        ] {
            assert_eq!(title_id(content.as_bytes()).as_deref(), Some(expected));
        }

        for content in [
            "PPSA12345",
            "UP0001-PPSA1234",
            "UP0001-PPSA123456",
            "UP0001-PPSA12345!",
            "UP0001-XXXX12345",
            "UP.0001-PPSA12345",
            "UP0001-PPSA12345TEST",
        ] {
            assert!(title_id(content.as_bytes()).is_none());
        }
    }

    #[test]
    fn json_omits_unknown_title() {
        let value = serde_json::to_value(PackageMetadata::default()).unwrap();

        assert_eq!(value["header"], "unknown");
        assert!(value.get("title_id").is_none());
    }
}
