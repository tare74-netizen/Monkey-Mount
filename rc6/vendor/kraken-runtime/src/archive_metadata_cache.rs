//! Standalone, read-only archive metadata diagnostics.
//! A metadata match is NOT a payload integrity check or runtime authorization.
//! No file I/O, network I/O, decompression or runtime integration.
use std::collections::{BTreeMap, HashMap};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VolumeSummary {
    pub name: String,
    pub size: u64,
    pub header_crc32: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ArchiveSummary {
    pub title_id: String,
    pub version: String,
    pub package_name: String,
    pub format: String,
    pub archive_id: Option<String>,
    pub index_crc32: u32,
    pub packed_bytes: u64,
    pub logical_bytes: u64,
    pub files: u64,
    pub chunks: u64,
    pub volumes: Vec<VolumeSummary>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MetadataComparison {
    Match,
    Mismatch(Vec<&'static str>),
    Incomplete,
}

fn volume_map(
    s: &ArchiveSummary
) -> Option<BTreeMap<&str, (u64, u32)>> {
    if s.volumes.is_empty() {
        return None;
    }

    let mut result = BTreeMap::new();

    for v in &s.volumes {
        if v.name.trim().is_empty()
            || v.size == 0
            || result.insert(
                v.name.as_str(),
                (v.size, v.header_crc32)
            ).is_some()
        {
            return None;
        }
    }

    Some(result)
}

pub fn compare_metadata(
    a: &ArchiveSummary,
    b: &ArchiveSummary
) -> MetadataComparison {
    use MetadataComparison::*;

    for s in [a, b] {
        if [
            &s.title_id,
            &s.version,
            &s.package_name,
            &s.format
        ]
        .iter()
        .any(|v| v.trim().is_empty())
            || s.files == 0
            || s.chunks == 0
            || s.packed_bytes == 0
            || s.logical_bytes == 0
        {
            return Incomplete;
        }
    }

    let (Some(av), Some(bv)) =
        (volume_map(a), volume_map(b))
    else {
        return Incomplete;
    };

    let mut diff = Vec::new();

    macro_rules! field {
        ($name:ident) => {
            if a.$name != b.$name {
                diff.push(stringify!($name));
            }
        };
    }

    field!(title_id);
    field!(version);
    field!(package_name);

    if !a.format.eq_ignore_ascii_case(&b.format) {
        diff.push("format");
    }

    field!(index_crc32);
    field!(packed_bytes);
    field!(logical_bytes);
    field!(files);
    field!(chunks);

    if av != bv {
        diff.push("volumes");
    }

    match (&a.archive_id, &b.archive_id) {
        (Some(x), Some(y)) if x != y => {
            diff.push("archive_id");
        }

        (Some(_), None) | (None, Some(_))
            if diff.is_empty() =>
        {
            return Incomplete;
        }

        _ => {}
    }

    if diff.is_empty() {
        Match
    } else {
        Mismatch(diff)
    }
}

struct Entry {
    revision: String,
    summary: ArchiveSummary,
}

/// In-memory cache of externally supplied summaries for diagnostic display.
/// The caller supplies an opaque revision token from its own metadata provider.
/// No claim is made that the token proves actual content integrity.
#[derive(Default)]
pub struct MetadataCache {
    sources: HashMap<String, Entry>,
}

impl MetadataCache {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn put(
        &mut self,
        source: String,
        revision: String,
        summary: ArchiveSummary
    ) {
        self.sources.insert(
            source,
            Entry { revision, summary }
        );
    }

    pub fn get(
        &self,
        source: &str,
        revision: &str
    ) -> Option<&ArchiveSummary> {
        if revision.is_empty() {
            return None;
        }

        self.sources
            .get(source)
            .filter(|e| e.revision == revision)
            .map(|e| &e.summary)
    }

    pub fn invalidate(&mut self, source: &str) {
        self.sources.remove(source);
    }

    pub fn clear(&mut self) {
        self.sources.clear();
    }

    pub fn compare(
        &self,
        a: (&str, &str),
        b: (&str, &str)
    ) -> MetadataComparison {
        match (
            self.get(a.0, a.1),
            self.get(b.0, b.1)
        ) {
            (Some(x), Some(y)) => {
                compare_metadata(x, y)
            }

            _ => MetadataComparison::Incomplete,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> ArchiveSummary {
        ArchiveSummary {
            title_id: "SAMPLE".into(),
            version: "1".into(),
            package_name: "example".into(),
            format: "zstd".into(),
            archive_id: Some("example-id".into()),
            index_crc32: 123,
            packed_bytes: 4096,
            logical_bytes: 8192,
            files: 2,
            chunks: 4,

            volumes: vec![
                VolumeSummary {
                    name: "part-a".into(),
                    size: 2048,
                    header_crc32: 45
                },
                VolumeSummary {
                    name: "part-b".into(),
                    size: 2048,
                    header_crc32: 67
                },
            ],
        }
    }

    #[test]
    fn identical_and_reordered() {
        let a = sample();
        let mut b = a.clone();

        b.volumes.reverse();

        assert_eq!(
            compare_metadata(&a, &b),
            MetadataComparison::Match
        );
    }

    #[test]
    fn different_crc() {
        let a = sample();
        let mut b = a.clone();

        b.index_crc32 += 1;

        assert_eq!(
            compare_metadata(&a, &b),
            MetadataComparison::Mismatch(
                vec!["index_crc32"]
            )
        );
    }

    #[test]
    fn different_volume_crc() {
        let a = sample();
        let mut b = a.clone();

        b.volumes[0].header_crc32 += 1;

        assert_eq!(
            compare_metadata(&a, &b),
            MetadataComparison::Mismatch(
                vec!["volumes"]
            )
        );
    }

    #[test]
    fn missing_volume_metadata() {
        let a = sample();
        let mut b = a.clone();

        b.volumes.clear();

        assert_eq!(
            compare_metadata(&a, &b),
            MetadataComparison::Incomplete
        );
    }

    #[test]
    fn revision_invalidation() {
        let mut c = MetadataCache::new();

        c.put("a".into(), "r1".into(), sample());
        c.put("b".into(), "r1".into(), sample());

        assert_eq!(
            c.compare(("a", "r1"), ("b", "r1")),
            MetadataComparison::Match
        );

        assert_eq!(
            c.compare(("a", "r2"), ("b", "r1")),
            MetadataComparison::Incomplete
        );

        c.invalidate("b");

        assert_eq!(
            c.compare(("a", "r1"), ("b", "r1")),
            MetadataComparison::Incomplete
        );
    }
}

/// Diagnostic grouping of two independently supplied index summaries.
/// SharedMetadata means only that one metadata display is sufficient.
/// It neither publishes a read map nor enables a runtime source.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum IndexReport {
    SharedMetadata,
    SeparateMetadata(Vec<&'static str>),
    Incomplete,
}

impl MetadataCache {
    pub fn index_report(
        &self,
        a: (&str, &str),
        b: (&str, &str)
    ) -> IndexReport {
        if a.0.is_empty()
            || b.0.is_empty()
            || a.0 == b.0
        {
            return IndexReport::Incomplete;
        }

        match self.compare(a, b) {
            MetadataComparison::Match => {
                IndexReport::SharedMetadata
            }

            MetadataComparison::Mismatch(fields) => {
                IndexReport::SeparateMetadata(fields)
            }

            MetadataComparison::Incomplete => {
                IndexReport::Incomplete
            }
        }
    }
}

#[cfg(test)]
mod index_report_tests {
    use super::*;

    fn sample() -> ArchiveSummary {
        ArchiveSummary {
            title_id: "SAMPLE".into(),
            version: "1".into(),
            package_name: "example".into(),
            format: "zstd".into(),
            archive_id: Some("example-id".into()),
            index_crc32: 123,
            packed_bytes: 4096,
            logical_bytes: 8192,
            files: 2,
            chunks: 4,

            volumes: vec![
                VolumeSummary {
                    name: "part-a".into(),
                    size: 4096,
                    header_crc32: 45
                }
            ],
        }
    }

    fn cache_with(
        b: ArchiveSummary
    ) -> MetadataCache {
        let mut c = MetadataCache::new();

        c.put(
            "local".into(),
            "a1".into(),
            sample()
        );

        c.put(
            "remote".into(),
            "b1".into(),
            b
        );

        c
    }

    #[test]
    fn same_metadata_one_display_group() {
        assert_eq!(
            cache_with(sample()).index_report(
                ("local", "a1"),
                ("remote", "b1")
            ),
            IndexReport::SharedMetadata
        );
    }

    #[test]
    fn index_diff_separate_groups() {
        let mut b = sample();
        b.index_crc32 += 1;

        assert_eq!(
            cache_with(b).index_report(
                ("local", "a1"),
                ("remote", "b1")
            ),
            IndexReport::SeparateMetadata(
                vec!["index_crc32"]
            )
        );
    }

    #[test]
    fn missing_source_or_revision() {
        let mut c = cache_with(sample());

        assert_eq!(
            c.index_report(
                ("local", "a1"),
                ("remote", "b2")
            ),
            IndexReport::Incomplete
        );

        c.invalidate("local");

        assert_eq!(
            c.index_report(
                ("local", "a1"),
                ("remote", "b1")
            ),
            IndexReport::Incomplete
        );
    }

    #[test]
    fn same_source_is_not_two_sources() {
        assert_eq!(
            cache_with(sample()).index_report(
                ("local", "a1"),
                ("local", "a1")
            ),
            IndexReport::Incomplete
        );
    }

    #[test]
    fn no_volume_info() {
        let mut b = sample();
        b.volumes.clear();

        assert_eq!(
            cache_with(b).index_report(
                ("local", "a1"),
                ("remote", "b1")
            ),
            IndexReport::Incomplete
        );
    }
}
