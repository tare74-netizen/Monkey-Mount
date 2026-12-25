// SPDX-License-Identifier: GPL-3.0-or-later

use crate::catalogue::{Catalogue, Row};
use crate::config::valid_rel;
use crate::data_dispatch::Reply;
use crate::protocol::*;
use crate::reader::ReadEngine;

use std::time::Instant;

pub struct ReadContext<'a> {
    row: &'a Row,
}

pub struct ReadOutcome {
    pub reply: Reply,
    pub elapsed_ns: u64,
}

impl<'a> ReadContext<'a> {
    pub fn resolve(catalogue: &'a Catalogue, request: &Request) -> Result<Self, Reply> {
        if !matches!(request.op, OP_READ | OP_MIRROR_READ) {
            return Err(Reply::error(STATUS_INVALID));
        }

        if request.length as usize > MAX_PAYLOAD {
            return Err(Reply::error(STATUS_INVALID));
        }

        let path = match std::str::from_utf8(&request.payload) {
            Ok(path) if valid_rel(path) => path,
            _ => return Err(Reply::error(STATUS_INVALID)),
        };

        let row = catalogue
            .lookup_validated(path)
            .ok_or_else(|| Reply::error(STATUS_NOT_FOUND))?;

        Ok(Self { row })
    }

    pub fn row(&self) -> &Row {
        self.row
    }

    pub fn read(&self, engine: &ReadEngine, request: &Request) -> ReadOutcome {
        let row = self.row();

        let started = Instant::now();

        let reply = match engine.read(row, request.offset, request.length as usize) {
            Ok(body) => Reply::ok(row.size, body),

            Err(error) => Reply::from_io(error),
        };

        let elapsed_ns = started.elapsed().as_nanos().min(u64::MAX as u128) as u64;

        ReadOutcome { reply, elapsed_ns }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cache::RamCache;
    use crate::config::Config;
    use crate::data_dispatch::DataDispatcher;
    use std::sync::Arc;

    fn dispatcher() -> DataDispatcher {
        let config = Config::default();

        let engine = Arc::new(ReadEngine::new(Arc::new(RamCache::new(
            config.cache_bytes(),
        ))));

        DataDispatcher::new(config, engine).unwrap()
    }

    fn request(op: u32, path: &[u8], length: u32) -> Request {
        Request {
            op,
            id: 1,
            offset: 0,
            length,
            payload: path.to_vec(),
        }
    }

    #[test]
    fn both_read_operations_resolve_identically() {
        let d = dispatcher();
        let snapshot = d.snapshot();

        for op in [OP_READ, OP_MIRROR_READ] {
            match ReadContext::resolve(&snapshot, &request(op, b"missing.pak", 1)) {
                Err(reply) => assert_eq!(reply.status, STATUS_NOT_FOUND),

                Ok(_) => panic!("Unexpected catalogue row"),
            }
        }
    }

    #[test]
    fn invalid_paths_rejected() {
        let d = dispatcher();
        let snapshot = d.snapshot();

        for path in [
            b"".as_slice(),
            b"../file.pak".as_slice(),
            b"/file.pak".as_slice(),
            &[0xff],
        ] {
            match ReadContext::resolve(&snapshot, &request(OP_READ, path, 1)) {
                Err(reply) => assert_eq!(reply.status, STATUS_INVALID),

                Ok(_) => panic!("Invalid path accepted"),
            }
        }
    }

    #[test]
    fn oversized_request_rejected() {
        let d = dispatcher();
        let snapshot = d.snapshot();

        match ReadContext::resolve(
            &snapshot,
            &request(OP_READ, b"file.pak", MAX_PAYLOAD as u32 + 1),
        ) {
            Err(reply) => assert_eq!(reply.status, STATUS_INVALID),

            Ok(_) => panic!("Oversized request accepted"),
        }
    }

    #[test]
    fn unrelated_operations_rejected() {
        let d = dispatcher();
        let snapshot = d.snapshot();

        for op in [
            OP_CATALOG,
            OP_STAT,
            OP_STATS,
            OP_PACKAGES,
            OP_PACKAGE_READ,
            OP_TELEMETRY,
            OP_SSD_PLAN,
        ] {
            match ReadContext::resolve(&snapshot, &request(op, b"file.pak", 1)) {
                Err(reply) => assert_eq!(reply.status, STATUS_INVALID),

                Ok(_) => panic!("Unexpected operation accepted"),
            }
        }
    }
}
