//! Optional cache for ordinary immutable byte sources on a Unix host.
//! Caller supplies a trusted source identity and a full-range read callback.
use crate::{Mirror, Range, controller::ManagedReader, policy::{Settings, Mode}, reader::Source};
use hybrid_mirror_portable::storage::validate_ranges;
use std::{io, path::Path, time::Duration};

pub struct HostSession {
    ranges: Vec<Range>,
    managed: Option<ManagedReader>,
    cache_error: Option<String>,
}

impl HostSession {
    pub fn open(
        dir: &Path, identity: [u8; 32], size: u64, ranges: Vec<Range>,
        settings: Settings, probe: impl Fn() -> io::Result<(u64, u64)> + Send + 'static,
    ) -> io::Result<Self> {
        if !validate_ranges(size, &ranges) || settings.max_percent > 100 {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "invalid source or settings"));
        }
        if !settings.enabled || settings.mode == Mode::Off {
            return Ok(Self { ranges, managed: None, cache_error: None });
        }
        let result = Mirror::open(dir, identity, size, ranges.clone(), 0)
            .and_then(|mirror| ManagedReader::new(mirror, settings, probe,
                Duration::from_secs(2), Duration::from_millis(8)));
        let (managed, cache_error) = match result {
            Ok(m) => (Some(m), None),
            Err(e) => (None, Some(e.to_string())),
        };
        Ok(Self { ranges, managed, cache_error })
    }

    pub fn cache_error(&self) -> Option<&str> { self.cache_error.as_deref() }

    pub fn read(&self, id: usize, output: &mut [u8],
        remote: impl FnOnce(Range, &mut [u8], bool) -> io::Result<bool>,
    ) -> io::Result<Source> {
        let range = *self.ranges.get(id).ok_or_else(|| io::Error::other("invalid range"))?;
        if output.len() != range.len as usize { return Err(io::Error::other("invalid length")); }
        if let Some(reader) = &self.managed { return reader.read(id, output, remote); }
        remote(range, output, false)?;
        Ok(Source::Remote)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn disabled_never_creates_directory() {
        let d = std::env::temp_dir().join(format!("mirror-off-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        let s = HostSession::open(&d, [1;32], 4, vec![Range {offset:0,len:4}],
            Settings::default(), || panic!("disabled probe")).unwrap();
        let mut out = [0;4];
        assert_eq!(s.read(0, &mut out, |_, b, pressure| {
            assert!(!pressure); b.copy_from_slice(b"data"); Ok(true)
        }).unwrap(), Source::Remote);
        assert_eq!(&out, b"data");
        assert!(!d.exists());
    }
    #[test]
    fn invalid_cache_directory_falls_back() {
        let d = std::env::temp_dir().join(format!("mirror-bad-dir-test-{}", std::process::id()));
        std::fs::write(&d, b"not a directory").unwrap();
        let s = HostSession::open(&d, [1;32], 4, vec![Range {offset:0,len:4}],
            Settings {enabled:true, ..Settings::default()}, || Ok((0,0))).unwrap();
        assert!(s.cache_error().is_some());
        let mut out = [0;4];
        assert_eq!(s.read(0, &mut out, |_, b, _| {
            b.copy_from_slice(b"data"); Ok(false)
        }).unwrap(), Source::Remote);
        assert_eq!(&out, b"data");
        assert_eq!(std::fs::read(&d).unwrap(), b"not a directory");
        std::fs::remove_file(d).unwrap();
    }
}
