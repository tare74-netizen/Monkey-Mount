// SPDX-License-Identifier: GPL-3.0-or-later

use crate::data_dispatch::Reply;
use crate::dispatch::{Operation, classify};
use crate::package_transfer::{TransferRegistry, enabled};
use crate::protocol::*;

#[derive(Debug)]
pub struct PackageDispatcher {
    encoded: Vec<u8>,
    transfers: TransferRegistry,
}

impl PackageDispatcher {
    pub fn new(encoded: Vec<u8>, transfers: TransferRegistry) -> std::io::Result<Self> {
        if encoded.is_empty() || encoded.len() > MAX_PAYLOAD {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "Invalid package catalogue size",
            ));
        }

        Ok(Self { encoded, transfers })
    }

    pub fn transfer_count(&self) -> usize {
        self.transfers.len()
    }

    pub fn execute(&self, request: &Request) -> Option<Reply> {
        self.execute_with_permission(request, enabled())
    }

    fn execute_with_permission(&self, request: &Request, allow: bool) -> Option<Reply> {
        if !matches!(request.op, OP_PACKAGES | OP_PACKAGE_READ) {
            return None;
        }

        let operation = match classify(request) {
            Ok(operation) => operation,

            Err(status) => {
                return Some(Reply::error(status));
            }
        };

        match operation {
            Operation::Packages => Some(Reply::ok(0, self.encoded.clone())),

            Operation::PackageRead => {
                if !allow {
                    return Some(Reply::error(STATUS_INVALID));
                }

                let token = match std::str::from_utf8(&request.payload) {
                    Ok(token) => token,

                    Err(_) => {
                        return Some(Reply::error(STATUS_INVALID));
                    }
                };

                match self
                    .transfers
                    .read_range(token, request.offset, request.length, allow)
                {
                    Ok((bytes, size)) => Some(Reply::ok(size, bytes)),

                    Err(error) => Some(Reply::from_io(error)),
                }
            }

            _ => Some(Reply::error(STATUS_INVALID)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::catalogue::Row;
    use crate::package_catalogue::PackageCatalogue;
    use crate::platform::identity;

    use std::fs;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};

    static NEXT: AtomicU64 = AtomicU64::new(0);

    struct Fixture(PathBuf);

    impl Fixture {
        fn new() -> Self {
            let path = std::env::temp_dir().join(format!(
                "monkey-pkg-dispatch-{}-{}",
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

    fn dispatcher() -> PackageDispatcher {
        PackageDispatcher::new(
            PackageCatalogue::default().encode().unwrap(),
            TransferRegistry::new(),
        )
        .unwrap()
    }

    fn request(op: u32, offset: u64, length: u32, payload: Vec<u8>) -> Request {
        Request {
            op,
            id: 42,
            offset,
            length,
            payload,
        }
    }

    #[test]
    fn op7_catalogue_wire_format() {
        let d = dispatcher();

        let r = d
            .execute_with_permission(&request(OP_PACKAGES, 0, 0, vec![]), false)
            .unwrap();

        assert_eq!(r.status, STATUS_OK);
        assert_eq!(r.value, 0);

        let v: serde_json::Value = serde_json::from_slice(&r.body).unwrap();

        assert_eq!(v["items"], serde_json::json!([]));

        assert_eq!(v["truncated"], false);
        assert_eq!(v["skipped"], 0);
    }

    #[test]
    fn op7_invalid_parameters() {
        let d = dispatcher();

        for req in [
            request(OP_PACKAGES, 1, 0, vec![]),
            request(OP_PACKAGES, 0, 1, vec![]),
            request(OP_PACKAGES, 0, 0, vec![1]),
        ] {
            let r = d.execute_with_permission(&req, true).unwrap();

            assert_eq!(r.status, STATUS_INVALID);
        }
    }

    #[test]
    fn op8_exact_read_and_wire_format() {
        let t = Fixture::new();

        let mut transfers = TransferRegistry::new();

        let token = transfers.admit(t.row(), "PPSA12345", true).unwrap();

        let d = PackageDispatcher::new(PackageCatalogue::default().encode().unwrap(), transfers)
            .unwrap();

        let r = d
            .execute_with_permission(&request(OP_PACKAGE_READ, 4, 6, token.into_bytes()), true)
            .unwrap();

        assert_eq!(r.status, STATUS_OK);
        assert_eq!(r.value, 16);
        assert_eq!(r.body, b"456789");

        let mut wire = Vec::new();

        r.write(&mut wire, 42).unwrap();

        assert_eq!(&wire[..4], b"BNP2");

        assert_eq!(u32::from_be_bytes(wire[8..12].try_into().unwrap()), 42);

        assert_eq!(u64::from_be_bytes(wire[12..20].try_into().unwrap()), 16);

        assert_eq!(u32::from_be_bytes(wire[20..24].try_into().unwrap()), 6);

        assert_eq!(&wire[24..], b"456789");
    }

    #[test]
    fn op8_disabled() {
        let d = dispatcher();

        let r = d
            .execute_with_permission(&request(OP_PACKAGE_READ, 0, 1, vec![b'a'; 64]), false)
            .unwrap();

        assert_eq!(r.status, STATUS_INVALID);
        assert_eq!(r.value, 0);
        assert!(r.body.is_empty());
    }

    #[test]
    fn op8_invalid_token() {
        let d = dispatcher();

        for token in [b"fixture.pkg".to_vec(), vec![b'a'; 64], vec![0xff; 64]] {
            let r = d
                .execute_with_permission(&request(OP_PACKAGE_READ, 0, 1, token), true)
                .unwrap();

            assert_eq!(r.status, STATUS_INVALID);
            assert!(r.body.is_empty());
        }
    }

    #[test]
    fn legacy_operations_untouched() {
        let d = dispatcher();

        for op in [
            OP_CATALOG,
            OP_STAT,
            OP_READ,
            OP_STATS,
            OP_MIRROR_READ,
            OP_MIRROR_PLAN,
            OP_TELEMETRY,
            OP_SSD_PLAN,
        ] {
            assert!(
                d.execute_with_permission(&request(op, 0, 0, vec![]), true,)
                    .is_none()
            );
        }
    }

    #[test]
    fn invalid_catalogue_size() {
        for encoded in [vec![], vec![0; MAX_PAYLOAD + 1]] {
            assert!(PackageDispatcher::new(encoded, TransferRegistry::new(),).is_err());
        }
    }
}
