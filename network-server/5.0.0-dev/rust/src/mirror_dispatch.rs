// SPDX-License-Identifier: GPL-3.0-or-later

use crate::catalogue::Row;
use crate::config::valid_rel;
use crate::data_dispatch::{DataDispatcher, Reply};
use crate::dispatch::{Operation, classify};
use crate::mirror_advice::MirrorAdvisor;
use crate::protocol::*;
use crate::reader::ReadEngine;

use std::sync::atomic::{AtomicU64, Ordering};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LearningMode {
    Off,
    Learn,
    Active,
}

#[derive(Debug, Clone, Copy)]
pub struct MirrorObservation {
    pub offset: u64,
    pub length: u32,
}

#[derive(Debug)]
pub struct MirrorResult {
    pub reply: Reply,
    pub observation: Option<MirrorObservation>,
}

#[derive(Debug, Clone, Copy)]
pub struct MirrorStats {
    pub requests: u64,
    pub hints: u64,
    pub restored: u64,
}

pub struct MirrorDispatcher {
    advisor: MirrorAdvisor,
    requests: AtomicU64,
    hints: AtomicU64,
}

impl Default for MirrorDispatcher {
    fn default() -> Self {
        Self::new()
    }
}

impl MirrorDispatcher {
    pub fn new() -> Self {
        Self {
            advisor: MirrorAdvisor::new(),
            requests: AtomicU64::new(0),
            hints: AtomicU64::new(0),
        }
    }

    pub fn advisor(&self) -> &MirrorAdvisor {
        &self.advisor
    }

    pub fn stats(&self) -> MirrorStats {
        MirrorStats {
            requests: self.requests.load(Ordering::Relaxed),
            hints: self.hints.load(Ordering::Relaxed),
            restored: self.advisor.restored(),
        }
    }

    fn error(status: u32) -> MirrorResult {
        MirrorResult {
            reply: Reply::error(status),
            observation: None,
        }
    }

    pub fn execute(
        &self,
        request: &Request,
        dispatcher: &DataDispatcher,
        engine: &ReadEngine,
        mode: LearningMode,
    ) -> Option<MirrorResult> {
        if request.op != OP_MIRROR_READ {
            return None;
        }

        match classify(request) {
            Ok(Operation::MirrorRead) => {}
            Err(status) => {
                return Some(Self::error(status));
            }
            _ => {
                return Some(Self::error(STATUS_INVALID));
            }
        }

        let path = match std::str::from_utf8(&request.payload) {
            Ok(path) if valid_rel(path) => path,
            _ => {
                return Some(Self::error(STATUS_INVALID));
            }
        };

        // One catalogue snapshot for lookup,
        // reading and revision-based advice.

        let catalogue = dispatcher.snapshot();

        let Some(row) = catalogue.lookup(path) else {
            return Some(Self::error(STATUS_NOT_FOUND));
        };

        let reply = match engine.read(row, request.offset, request.length as usize) {
            Ok(body) => Reply::ok(row.size, body),
            Err(error) => Reply::from_io(error),
        };

        Some(self.finish(row, request, reply, mode))
    }

    pub(crate) fn finish(
        &self,
        row: &Row,
        request: &Request,
        mut reply: Reply,
        mode: LearningMode,
    ) -> MirrorResult {
        if reply.status != STATUS_OK {
            return MirrorResult {
                reply,
                observation: None,
            };
        }

        self.requests.fetch_add(1, Ordering::Relaxed);

        let eligible = mode != LearningMode::Off
            && row.suffix == ".pak"
            && request.length > 0
            && request.length as usize <= BLOCK_SIZE
            && reply.body.len() == request.length as usize
            && reply.value < MIRROR_HINT_BIT;

        let mut observation = None;

        if eligible {
            observation = Some(MirrorObservation {
                offset: request.offset,
                length: request.length,
            });

            if mode == LearningMode::Active
                && self
                    .advisor
                    .observe(&row.revision, request.offset, request.length, true)
            {
                reply.value |= MIRROR_HINT_BIT;

                self.hints.fetch_add(1, Ordering::Relaxed);
            }
        }

        MirrorResult { reply, observation }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row() -> Row {
        Row {
            path: "Game/data.pak".into(),
            revision: "r1".into(),
            suffix: ".pak".into(),
            size: 4096,
            root: std::path::PathBuf::new(),
            rel: "Game/data.pak".into(),
        }
    }

    fn request() -> Request {
        Request {
            op: OP_MIRROR_READ,
            id: 42,
            offset: 64,
            length: 128,
            payload: b"Game/data.pak".to_vec(),
        }
    }

    fn reply() -> Reply {
        Reply::ok(4096, vec![7; 128])
    }

    #[test]
    fn active_second_read_gets_hint() {
        let d = MirrorDispatcher::new();

        let first = d.finish(&row(), &request(), reply(), LearningMode::Active);

        let second = d.finish(&row(), &request(), reply(), LearningMode::Active);

        assert_eq!(first.reply.value, 4096);

        assert_eq!(second.reply.value, 4096 | MIRROR_HINT_BIT);

        assert_eq!(first.reply.body, second.reply.body);

        assert_eq!(d.stats().requests, 2);
        assert_eq!(d.stats().hints, 1);
    }

    #[test]
    fn off_never_hints() {
        let d = MirrorDispatcher::new();

        for _ in 0..10 {
            let r = d.finish(&row(), &request(), reply(), LearningMode::Off);

            assert_eq!(r.reply.value, 4096);
            assert!(r.observation.is_none());
        }

        assert_eq!(d.stats().requests, 10);
        assert_eq!(d.stats().hints, 0);
    }

    #[test]
    fn learn_collects_without_hints() {
        let d = MirrorDispatcher::new();

        for _ in 0..10 {
            let r = d.finish(&row(), &request(), reply(), LearningMode::Learn);

            assert_eq!(r.reply.value, 4096);

            let observation = r.observation.unwrap();

            assert_eq!(observation.offset, 64);
            assert_eq!(observation.length, 128);
        }

        assert_eq!(d.stats().hints, 0);
    }

    #[test]
    fn short_read_never_hints() {
        let d = MirrorDispatcher::new();

        for _ in 0..10 {
            let r = d.finish(
                &row(),
                &request(),
                Reply::ok(4096, vec![7; 64]),
                LearningMode::Active,
            );

            assert_eq!(r.reply.value, 4096);
            assert!(r.observation.is_none());
        }

        assert_eq!(d.stats().hints, 0);
    }

    #[test]
    fn non_pak_never_hints() {
        let d = MirrorDispatcher::new();

        let mut r = row();
        r.suffix = ".bin".into();

        for _ in 0..10 {
            let result = d.finish(&r, &request(), reply(), LearningMode::Active);

            assert_eq!(result.reply.value, 4096);
            assert!(result.observation.is_none());
        }
    }

    #[test]
    fn failed_read_not_counted() {
        let d = MirrorDispatcher::new();

        let result = d.finish(
            &row(),
            &request(),
            Reply::error(STATUS_IO),
            LearningMode::Active,
        );

        assert_eq!(result.reply.status, STATUS_IO);
        assert!(result.observation.is_none());
        assert_eq!(d.stats().requests, 0);
        assert_eq!(d.stats().hints, 0);
    }

    #[test]
    fn wire_size_and_payload_preserved() {
        let d = MirrorDispatcher::new();

        d.finish(&row(), &request(), reply(), LearningMode::Active);

        let r = d.finish(&row(), &request(), reply(), LearningMode::Active);

        let mut wire = Vec::new();

        r.reply.write(&mut wire, 42).unwrap();

        assert_eq!(&wire[..4], b"BNP2");

        let value = u64::from_be_bytes(wire[12..20].try_into().unwrap());

        assert_eq!(value & !MIRROR_HINT_BIT, 4096);

        assert_ne!(value & MIRROR_HINT_BIT, 0);
        assert_eq!(&wire[24..], &[7u8; 128]);
    }

    #[test]
    fn restored_range_hints_immediately() {
        let d = MirrorDispatcher::new();

        assert!(d.advisor().restore_range("r1", 64, 128, 4096, 2));

        let result = d.finish(&row(), &request(), reply(), LearningMode::Active);

        assert_eq!(result.reply.value, 4096 | MIRROR_HINT_BIT);

        assert_eq!(d.stats().restored, 1);
    }
}
