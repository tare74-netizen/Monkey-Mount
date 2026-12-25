// SPDX-License-Identifier: GPL-3.0-or-later

use crate::catalogue::Row;
use crate::mirror_advice::MirrorAdvisor;
use crate::protocol::BLOCK_SIZE;
use serde::{Deserialize, Serialize};

pub const SPANS_PER_WINDOW: usize = 4;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct MirrorSpan {
    #[serde(rename = "Offset", alias = "offset")]
    pub offset: u64,

    #[serde(rename = "Length", alias = "length")]
    pub length: u32,

    #[serde(rename = "Count", alias = "count")]
    pub count: u8,
}

fn same_window(a: u64, b: u64) -> bool {
    a / BLOCK_SIZE as u64 == b / BLOCK_SIZE as u64
}

pub fn valid_spans(window: u64, spans: &[MirrorSpan]) -> bool {
    if spans.len() > SPANS_PER_WINDOW {
        return false;
    }

    for (i, span) in spans.iter().enumerate() {
        if span.count == 0
            || span.length == 0
            || span.length as usize > BLOCK_SIZE
            || !same_window(span.offset, window)
        {
            return false;
        }

        if spans[..i]
            .iter()
            .any(|previous| previous.offset == span.offset && previous.length == span.length)
        {
            return false;
        }
    }

    true
}

pub fn record_span(window: u64, spans: &mut Vec<MirrorSpan>, offset: u64, length: u32) {
    if length == 0
        || length as usize > BLOCK_SIZE
        || !same_window(offset, window)
        || !valid_spans(window, spans)
    {
        return;
    }

    let mut victim = 0;

    for i in 0..spans.len() {
        if spans[i].offset == offset && spans[i].length == length {
            spans[i].count = spans[i].count.saturating_add(1);

            return;
        }

        if spans[i].count < spans[victim].count {
            victim = i;
        }
    }

    let span = MirrorSpan {
        offset,
        length,
        count: 1,
    };

    if spans.len() < SPANS_PER_WINDOW {
        spans.push(span);
    } else {
        spans[victim] = span;
    }
}

pub fn restore_spans(
    advisor: &MirrorAdvisor,
    row: &Row,
    recorded_path: &str,
    recorded_revision: &str,
    window: u64,
    spans: &[MirrorSpan],
) {
    if row.size == 0
        || row.path != recorded_path
        || row.revision != recorded_revision
        || !valid_spans(window, spans)
    {
        return;
    }

    for span in spans {
        advisor.restore_range(
            &row.revision,
            span.offset,
            span.length,
            row.size,
            span.count,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exact_ranges_remain_distinct() {
        let mut spans = Vec::new();

        record_span(0, &mut spans, 64, 128);
        record_span(0, &mut spans, 65, 128);
        record_span(0, &mut spans, 64, 129);
        record_span(0, &mut spans, 64, 128);

        assert_eq!(spans.len(), 3);
        assert_eq!(spans[0].count, 2);
        assert!(valid_spans(0, &spans));
    }

    #[test]
    fn bounded_history() {
        let mut spans = Vec::new();

        for length in 64..70 {
            record_span(0, &mut spans, 100, length);
            record_span(0, &mut spans, 100, length);
        }

        assert_eq!(spans.len(), SPANS_PER_WINDOW);
        assert!(valid_spans(0, &spans));
    }

    #[test]
    fn least_frequent_range_replaced() {
        let mut spans = Vec::new();

        for offset in 0..4 {
            record_span(0, &mut spans, offset, 128);
        }

        record_span(0, &mut spans, 0, 128);
        record_span(0, &mut spans, 1, 128);
        record_span(0, &mut spans, 2, 128);

        record_span(0, &mut spans, 10, 128);

        assert_eq!(spans.len(), 4);
        assert!(!spans.iter().any(|s| s.offset == 3));
        assert!(spans.iter().any(|s| s.offset == 10));
    }

    #[test]
    fn invalid_ranges_rejected() {
        let mut spans = Vec::new();

        record_span(0, &mut spans, 0, 0);

        record_span(0, &mut spans, 0, BLOCK_SIZE as u32 + 1);

        record_span(0, &mut spans, BLOCK_SIZE as u64, 128);

        assert!(spans.is_empty());
    }

    #[test]
    fn duplicate_history_rejected() {
        let span = MirrorSpan {
            offset: 64,
            length: 128,
            count: 2,
        };

        assert!(!valid_spans(0, &[span, span]));
    }

    #[test]
    fn saturating_count() {
        let mut spans = Vec::new();

        for _ in 0..1000 {
            record_span(0, &mut spans, 64, 128);
        }

        assert_eq!(spans[0].count, 255);
    }

    #[test]
    fn legacy_json_format() {
        let span = MirrorSpan {
            offset: 64,
            length: 128,
            count: 2,
        };

        let encoded = serde_json::to_value(span).unwrap();

        assert_eq!(encoded["Offset"], 64);
        assert_eq!(encoded["Length"], 128);
        assert_eq!(encoded["Count"], 2);

        let decoded: MirrorSpan = serde_json::from_value(encoded).unwrap();

        assert_eq!(decoded, span);
    }

    #[test]
    fn restore_checks_path_revision_and_bounds() {
        let advisor = MirrorAdvisor::new();

        let row = Row {
            path: "Game/data.pak".into(),
            revision: "revision-a".into(),
            suffix: ".pak".into(),
            size: 4096,
            root: std::path::PathBuf::new(),
            rel: "Game/data.pak".into(),
        };

        let spans = [
            MirrorSpan {
                offset: 64,
                length: 128,
                count: 2,
            },
            MirrorSpan {
                offset: 4090,
                length: 128,
                count: 2,
            },
        ];

        restore_spans(&advisor, &row, "Other/data.pak", "revision-a", 0, &spans);

        restore_spans(&advisor, &row, "Game/data.pak", "revision-b", 0, &spans);

        assert_eq!(advisor.restored(), 0);

        restore_spans(&advisor, &row, "Game/data.pak", "revision-a", 0, &spans);

        assert_eq!(advisor.restored(), 1);
        assert!(advisor.observe("revision-a", 64, 128, true));
    }
}
