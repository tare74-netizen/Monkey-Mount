// SPDX-License-Identifier: GPL-3.0-or-later

use crate::catalogue::Row;
use crate::config::valid_rel;
use crate::mirror_history::{MirrorSpan, valid_spans};
use crate::protocol::MAX_MIRROR_PLAN;

use serde::{Deserialize, Serialize};
use std::cmp::Ordering;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlanRange {
    #[serde(rename = "file")]
    pub name: String,
    pub offset: u64,
    pub length: u32,

    #[serde(skip)]
    pub hits: u8,
}

pub fn is_archive_index(path: &str) -> bool {
    matches!(
        path.rsplit('/').next(),
        Some("ampr_zstd.index") | Some("ampr_assets.index")
    )
}

fn compare(a: &PlanRange, b: &PlanRange) -> Ordering {
    b.hits
        .cmp(&a.hits)
        .then_with(|| a.name.cmp(&b.name))
        .then_with(|| a.offset.cmp(&b.offset))
        .then_with(|| a.length.cmp(&b.length))
}

#[derive(Default)]
pub struct MirrorPlan {
    ranges: Vec<PlanRange>,
}

impl MirrorPlan {
    pub fn new() -> Self {
        Self {
            ranges: Vec::with_capacity(MAX_MIRROR_PLAN),
        }
    }

    pub fn consider(
        &mut self,
        row: &Row,
        recorded_path: &str,
        recorded_revision: &str,
        prefix: &str,
        same_group: bool,
        window: u64,
        spans: &[MirrorSpan],
    ) {
        if !same_group
            || row.path != recorded_path
            || row.revision != recorded_revision
            || row.suffix != ".pak"
            || row.size == 0
            || !valid_spans(window, spans)
        {
            return;
        }

        let Some(name) = row.path.strip_prefix(prefix) else {
            return;
        };

        if !valid_rel(name) {
            return;
        }

        for span in spans {
            if span.count < 2
                || span.offset >= row.size
                || u64::from(span.length) > row.size - span.offset
            {
                continue;
            }

            let item = PlanRange {
                name: name.to_owned(),
                offset: span.offset,
                length: span.length,
                hits: span.count,
            };

            self.insert(item);
        }
    }

    fn insert(&mut self, item: PlanRange) {
        let i = self
            .ranges
            .partition_point(|existing| compare(existing, &item) == Ordering::Less);

        if i >= MAX_MIRROR_PLAN {
            return;
        }

        if self.ranges.len() == MAX_MIRROR_PLAN {
            self.ranges.pop();
        }

        self.ranges.insert(i, item);
    }

    pub fn ranges(&self) -> &[PlanRange] {
        &self.ranges
    }

    pub fn json(&self) -> serde_json::Result<Vec<u8>> {
        serde_json::to_vec(&self.ranges)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(path: &str) -> Row {
        Row {
            path: path.into(),
            revision: "r1".into(),
            suffix: ".pak".into(),
            size: 1048576,
            root: std::path::PathBuf::new(),
            rel: path.into(),
        }
    }

    fn span(offset: u64, length: u32, count: u8) -> MirrorSpan {
        MirrorSpan {
            offset,
            length,
            count,
        }
    }

    #[test]
    fn archive_index_names() {
        assert!(is_archive_index("Game/ampr_zstd.index"));

        assert!(is_archive_index("Game/ampr_assets.index"));

        assert!(!is_archive_index("Game/data.pak"));
    }

    #[test]
    fn repeated_ranges_ranked_first() {
        let mut plan = MirrorPlan::new();
        let r = row("Game/data.pak");

        let spans = [span(64, 128, 2), span(128, 128, 3), span(256, 128, 1)];

        plan.consider(&r, &r.path, &r.revision, "Game/", true, 0, &spans);

        assert_eq!(plan.ranges().len(), 2);
        assert_eq!(plan.ranges()[0].offset, 128);
        assert_eq!(plan.ranges()[1].offset, 64);
    }

    #[test]
    fn stale_revision_rejected() {
        let mut plan = MirrorPlan::new();
        let r = row("Game/data.pak");

        plan.consider(
            &r,
            &r.path,
            "old-revision",
            "Game/",
            true,
            0,
            &[span(64, 128, 3)],
        );

        assert!(plan.ranges().is_empty());
    }

    #[test]
    fn different_group_rejected() {
        let mut plan = MirrorPlan::new();
        let r = row("Game/data.pak");

        plan.consider(
            &r,
            &r.path,
            &r.revision,
            "Game/",
            false,
            0,
            &[span(64, 128, 3)],
        );

        assert!(plan.ranges().is_empty());
    }

    #[test]
    fn invalid_bounds_rejected() {
        let mut plan = MirrorPlan::new();
        let mut r = row("Game/data.pak");

        r.size = 100;

        plan.consider(
            &r,
            &r.path,
            &r.revision,
            "Game/",
            true,
            0,
            &[span(64, 128, 3)],
        );

        assert!(plan.ranges().is_empty());
    }

    #[test]
    fn maximum_64_ranges() {
        let mut plan = MirrorPlan::new();

        for i in 0..100u8 {
            let r = row(&format!("Game/data-{i:03}.pak"));

            plan.consider(
                &r,
                &r.path,
                &r.revision,
                "Game/",
                true,
                0,
                &[span(64, 128, i + 2)],
            );
        }

        assert_eq!(plan.ranges().len(), MAX_MIRROR_PLAN);

        assert_eq!(plan.ranges()[0].hits, 101);
        assert_eq!(plan.ranges()[63].hits, 38);
    }

    #[test]
    fn deterministic_order() {
        let mut plan = MirrorPlan::new();

        for name in ["z.pak", "a.pak", "m.pak"] {
            let r = row(&format!("Game/{name}"));

            plan.consider(
                &r,
                &r.path,
                &r.revision,
                "Game/",
                true,
                0,
                &[span(128, 64, 3), span(64, 128, 3), span(64, 64, 3)],
            );
        }

        assert_eq!(plan.ranges()[0].name, "a.pak");
        assert_eq!(plan.ranges()[0].offset, 64);
        assert_eq!(plan.ranges()[0].length, 64);
        assert_eq!(plan.ranges()[1].length, 128);
        assert_eq!(plan.ranges()[2].offset, 128);
    }

    #[test]
    fn legacy_json_wire_format() {
        let mut plan = MirrorPlan::new();
        let r = row("Game/data.pak");

        plan.consider(
            &r,
            &r.path,
            &r.revision,
            "Game/",
            true,
            0,
            &[span(64, 128, 3)],
        );

        let value: serde_json::Value = serde_json::from_slice(&plan.json().unwrap()).unwrap();

        assert_eq!(value[0]["file"], "data.pak");
        assert_eq!(value[0]["offset"], 64);
        assert_eq!(value[0]["length"], 128);

        assert!(value[0].get("hits").is_none());

        assert_eq!(MirrorPlan::new().json().unwrap(), b"[]");
    }
}
