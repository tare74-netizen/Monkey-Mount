// SPDX-License-Identifier: GPL-3.0-or-later

use crate::config::valid_rel;
use std::ffi::CString;
use std::fs::{File, Metadata};
use std::io;
use std::os::fd::{AsRawFd, FromRawFd, RawFd};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{FileExt, MetadataExt};
use std::path::{Component, Path};

fn invalid() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, "Invalid export path")
}

fn open_at(fd: RawFd, name: &[u8], flags: libc::c_int) -> io::Result<File> {
    let name = CString::new(name).map_err(|_| invalid())?;

    let result = unsafe { libc::openat(fd, name.as_ptr(), flags) };

    if result < 0 {
        return Err(io::Error::last_os_error());
    }

    Ok(unsafe { File::from_raw_fd(result) })
}

fn root_fd(root: &Path) -> io::Result<File> {
    if !root.is_absolute() {
        return Err(invalid());
    }

    let flags = libc::O_RDONLY | libc::O_DIRECTORY | libc::O_CLOEXEC | libc::O_NOFOLLOW;

    let mut fd = open_at(libc::AT_FDCWD, b"/", flags)?;

    for component in root.components() {
        match component {
            Component::RootDir => {}
            Component::Normal(name) => {
                fd = open_at(fd.as_raw_fd(), name.as_bytes(), flags)?;
            }
            _ => return Err(invalid()),
        }
    }

    Ok(fd)
}

pub fn check_root(root: &Path) -> io::Result<()> {
    root_fd(root).map(drop)
}

pub fn safe_open(root: &Path, rel: &str) -> io::Result<File> {
    if !valid_rel(rel) {
        return Err(invalid());
    }

    let mut fd = root_fd(root)?;
    let mut parts = rel.split('/').peekable();

    while let Some(part) = parts.next() {
        let mut flags = libc::O_RDONLY | libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_CLOEXEC;

        if parts.peek().is_some() {
            flags |= libc::O_DIRECTORY;
        }

        fd = open_at(fd.as_raw_fd(), part.as_bytes(), flags)?;
    }

    if !fd.metadata()?.is_file() {
        return Err(invalid());
    }

    Ok(fd)
}

pub fn identity(_file: &File, st: &Metadata) -> io::Result<String> {
    let mtime = i128::from(st.mtime()) * 1_000_000_000 + i128::from(st.mtime_nsec());

    let ctime = i128::from(st.ctime()) * 1_000_000_000 + i128::from(st.ctime_nsec());

    Ok(format!(
        "{}: {}: {}: {}: {}",
        st.dev(),
        st.ino(),
        st.size(),
        mtime,
        ctime,
    ))
}

pub fn read_at(file: &File, buffer: &mut [u8], offset: u64) -> io::Result<()> {
    file.read_exact_at(buffer, offset)
}

pub fn replace_file(source: &Path, destination: &Path) -> io::Result<()> {
    std::fs::rename(source, destination)
}

pub fn drive_roots() -> Vec<String> {
    vec!["/".into()]
}

pub fn memory_info() -> Option<(u64, u64)> {
    let text = std::fs::read_to_string("/proc/meminfo").ok()?;

    let mut total = None;
    let mut available = None;

    for line in text.lines() {
        let mut fields = line.split_whitespace();

        match fields.next() {
            Some("MemTotal:") => {
                total = fields
                    .next()
                    .and_then(|v| v.parse::<u64>().ok())
                    .and_then(|v| v.checked_mul(1024));
            }
            Some("MemAvailable:") => {
                available = fields
                    .next()
                    .and_then(|v| v.parse::<u64>().ok())
                    .and_then(|v| v.checked_mul(1024));
            }
            _ => {}
        }
    }

    let mut total = total?;
    let mut available = available?;

    if total == 0 {
        return None;
    }

    if let Ok(groups) = std::fs::read_to_string("/proc/self/cgroup") {
        for line in groups.lines() {
            let Some(group) = line.strip_prefix("0::/") else {
                continue;
            };

            let base = Path::new("/sys/fs/cgroup");
            let mut path = base.join(group);

            if path.components().any(|c| matches!(c, Component::ParentDir)) {
                continue;
            }

            loop {
                let limit = std::fs::read_to_string(path.join("memory.max"))
                    .ok()
                    .and_then(|v| v.trim().parse::<u64>().ok());

                let current = std::fs::read_to_string(path.join("memory.current"))
                    .ok()
                    .and_then(|v| v.trim().parse::<u64>().ok());

                if let (Some(limit), Some(current)) = (limit, current) {
                    if limit > 0 {
                        total = total.min(limit);
                        available = available.min(limit.saturating_sub(current));
                    }
                }

                if path == base || !path.starts_with(base) {
                    break;
                }

                if !path.pop() {
                    break;
                }
            }
        }
    }

    Some((total, available.min(total)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};

    static NEXT: AtomicU64 = AtomicU64::new(0);

    struct Fixture(PathBuf);

    impl Fixture {
        fn new() -> Self {
            let path = std::env::temp_dir().join(format!(
                "monkey-platform-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));

            std::fs::create_dir(&path).unwrap();
            Self(path)
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn positional_read() {
        let t = Fixture::new();

        std::fs::write(t.0.join("data.bin"), b"0123456789").unwrap();

        let f = safe_open(&t.0, "data.bin").unwrap();
        let mut b = [0u8; 4];

        read_at(&f, &mut b, 3).unwrap();
        assert_eq!(&b, b"3456");
    }

    #[test]
    fn revision_legacy_format() {
        let t = Fixture::new();

        std::fs::write(t.0.join("data.bin"), b"abc").unwrap();

        let f = safe_open(&t.0, "data.bin").unwrap();
        let st = f.metadata().unwrap();

        let rev = identity(&f, &st).unwrap();

        assert_eq!(
            rev,
            format!(
                "{}: {}: {}: {}: {}",
                st.dev(),
                st.ino(),
                st.size(),
                i128::from(st.mtime()) * 1_000_000_000 + i128::from(st.mtime_nsec()),
                i128::from(st.ctime()) * 1_000_000_000 + i128::from(st.ctime_nsec()),
            )
        );
    }

    #[test]
    fn rejects_symlinks() {
        let t = Fixture::new();

        std::fs::write(t.0.join("data.bin"), b"abc").unwrap();

        symlink(t.0.join("data.bin"), t.0.join("link.bin")).unwrap();

        assert!(safe_open(&t.0, "link.bin").is_err());
    }

    #[test]
    fn rejects_directory_symlink() {
        let t = Fixture::new();

        std::fs::create_dir(t.0.join("real")).unwrap();

        std::fs::write(t.0.join("real/data.bin"), b"abc").unwrap();

        symlink(t.0.join("real"), t.0.join("link")).unwrap();

        assert!(safe_open(&t.0, "link/data.bin").is_err());

        assert!(check_root(&t.0.join("link")).is_err());
    }

    #[test]
    fn rejects_traversal_and_directories() {
        let t = Fixture::new();

        std::fs::create_dir(t.0.join("dir")).unwrap();

        assert!(safe_open(&t.0, "../data").is_err());
        assert!(safe_open(&t.0, "/etc/passwd").is_err());
        assert!(safe_open(&t.0, "dir").is_err());
    }

    #[test]
    fn atomic_replace() {
        let t = Fixture::new();

        let src = t.0.join("new");
        let dst = t.0.join("old");

        std::fs::write(&src, b"new").unwrap();
        std::fs::write(&dst, b"old").unwrap();

        replace_file(&src, &dst).unwrap();

        assert_eq!(std::fs::read(dst).unwrap(), b"new");
        assert!(!src.exists());
    }

    #[test]
    fn linux_memory_probe() {
        let (total, available) = memory_info().unwrap();
        assert!(total > 0);
        assert!(available <= total);
    }
}
