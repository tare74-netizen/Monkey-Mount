// SPDX-License-Identifier: GPL-3.0-or-later

use crate::config::valid_rel;
use std::fs::{File, Metadata};
use std::io;
use std::os::windows::ffi::OsStrExt;
use std::os::windows::fs::{FileExt, MetadataExt};
use std::os::windows::io::AsRawHandle;
use std::path::Path;

use windows_sys::Win32::Foundation::HANDLE;
use windows_sys::Win32::Storage::FileSystem::*;
use windows_sys::Win32::System::SystemInformation::*;

fn invalid() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, "Invalid export path")
}

fn wide(path: &Path) -> Vec<u16> {
    path.as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect()
}

fn reparse(path: &Path) -> io::Result<bool> {
    let st = std::fs::symlink_metadata(path)?;

    Ok(st.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0)
}

pub fn check_root(root: &Path) -> io::Result<()> {
    if !root.is_absolute() || root.to_string_lossy().starts_with("\\\\") {
        return Err(invalid());
    }

    for p in root.ancestors() {
        if p.as_os_str().is_empty() {
            continue;
        }

        if reparse(p)? || !std::fs::metadata(p)?.is_dir() {
            return Err(invalid());
        }
    }

    Ok(())
}

pub fn safe_open(root: &Path, rel: &str) -> io::Result<File> {
    if !valid_rel(rel) {
        return Err(invalid());
    }

    check_root(root)?;

    let mut path = root.to_path_buf();

    for part in rel.split('/') {
        path.push(part);

        if reparse(&path)? {
            return Err(invalid());
        }
    }

    let file = File::open(&path)?;

    if !file.metadata()?.is_file() {
        return Err(invalid());
    }

    let mut buffer = vec![0u16; 32768];

    let n = unsafe {
        GetFinalPathNameByHandleW(
            file.as_raw_handle() as HANDLE,
            buffer.as_mut_ptr(),
            buffer.len() as u32,
            0,
        )
    } as usize;

    if n == 0 || n >= buffer.len() {
        return Err(io::Error::last_os_error());
    }

    let actual = String::from_utf16_lossy(&buffer[..n]);
    let actual = actual.strip_prefix("\\\\?\\").unwrap_or(&actual);

    // GetFinalPathNameByHandleW returns a normalized DOS path. Windows may
    // supply an 8.3 spelling for TEMP or a user-selected library root; the
    // configuration may also use forward slashes. Preserve the fast lexical
    // comparison and all reparse checks. Only expand the configured root
    // (not request components), and still require an exact final handle path.
    let expected = path.to_string_lossy().replace('/', "\\");
    if actual.to_lowercase() != expected.to_lowercase() {
        let root_wide = wide(root);
        let mut long = vec![0u16; 32768];
        let count = unsafe {
            GetLongPathNameW(root_wide.as_ptr(), long.as_mut_ptr(), long.len() as u32)
        } as usize;
        if count == 0 || count >= long.len() {
            return Err(invalid());
        }
        let expanded = String::from_utf16_lossy(&long[..count]);
        let expanded = expanded.trim_end_matches(['\\', '/']).replace('/', "\\");
        let expected = format!("{}\\{}", expanded, rel.replace('/', "\\"));
        if actual.to_lowercase() != expected.to_lowercase() {
            #[cfg(test)]
            eprintln!("Windows final path mismatch: actual={actual:?}, expected={expected:?}");
            return Err(invalid());
        }
    }

    Ok(file)
}

fn filetime_ns(ticks: u64) -> i128 {
    (i128::from(ticks) - 116444736000000000i128) * 100
}

pub fn identity(file: &File, st: &Metadata) -> io::Result<String> {
    let mut info: BY_HANDLE_FILE_INFORMATION = unsafe { std::mem::zeroed() };

    let ok = unsafe { GetFileInformationByHandle(file.as_raw_handle() as HANDLE, &mut info) };

    if ok == 0 {
        return Err(io::Error::last_os_error());
    }

    let index = (u64::from(info.nFileIndexHigh) << 32) | u64::from(info.nFileIndexLow);

    let created = (u64::from(info.ftCreationTime.dwHighDateTime) << 32)
        | u64::from(info.ftCreationTime.dwLowDateTime);

    Ok(format!(
        "win:{}:{}:{}:{}:{}",
        info.dwVolumeSerialNumber,
        index,
        st.file_size(),
        filetime_ns(st.last_write_time()),
        filetime_ns(created),
    ))
}

pub fn read_at(file: &File, mut buffer: &mut [u8], mut offset: u64) -> io::Result<()> {
    while !buffer.is_empty() {
        match file.seek_read(buffer, offset) {
            Ok(0) => {
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "Short file read",
                ));
            }
            Ok(n) => {
                offset = offset.checked_add(n as u64).ok_or_else(invalid)?;
                buffer = &mut buffer[n..];
            }
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }

    Ok(())
}

pub fn replace_file(source: &Path, destination: &Path) -> io::Result<()> {
    let source = wide(source);
    let destination = wide(destination);

    let ok = unsafe {
        MoveFileExW(
            source.as_ptr(),
            destination.as_ptr(),
            MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH,
        )
    };

    if ok == 0 {
        return Err(io::Error::last_os_error());
    }

    Ok(())
}

pub fn drive_roots() -> Vec<String> {
    ('A'..='Z')
        .map(|c| format!("{}:\\", c))
        .filter(|p| Path::new(p).is_dir())
        .collect()
}

pub fn memory_info() -> Option<(u64, u64)> {
    let mut status: MEMORYSTATUSEX = unsafe { std::mem::zeroed() };

    status.dwLength = std::mem::size_of::<MEMORYSTATUSEX>() as u32;

    let ok = unsafe { GlobalMemoryStatusEx(&mut status) };

    if ok == 0 || status.ullTotalPhys == 0 {
        return None;
    }

    Some((
        status.ullTotalPhys,
        status.ullAvailPhys.min(status.ullTotalPhys),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_safe_open_normalizes_root_spelling() {
        let root = std::env::temp_dir().join(format!(
            "monkey-platform-windows-long-root-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos(),
        ));
        std::fs::create_dir_all(root.join("folder")).unwrap();
        std::fs::write(root.join("folder").join("data.pak"), b"fixture").unwrap();

        let result = (|| -> io::Result<()> {
            let mixed = root.to_string_lossy().replace('\\', "/");
            assert!(safe_open(Path::new(&mixed), "folder/data.pak").is_ok());
            let mut short = vec![0u16; 32768];
            let encoded = wide(&root);
            let count = unsafe {
                GetShortPathNameW(encoded.as_ptr(), short.as_mut_ptr(), short.len() as u32)
            } as usize;
            if count > 0 && count < short.len() {
                let short = String::from_utf16_lossy(&short[..count]);
                assert!(safe_open(Path::new(&short), "folder/data.pak").is_ok());
            }
            assert!(safe_open(&root, "../data.pak").is_err());
            assert!(safe_open(&root, "folder/missing.pak").is_err());
            Ok(())
        })();
        std::fs::remove_dir_all(&root).unwrap();
        result.unwrap();
    }

    #[test]
    fn windows_epoch() {
        assert_eq!(filetime_ns(116444736000000000), 0);

        assert_eq!(filetime_ns(116444736010000000), 1000000000);
    }

    #[test]
    fn windows_memory_probe() {
        let (total, available) = memory_info().unwrap();
        assert!(total > 0);
        assert!(available <= total);
    }

    #[test]
    fn windows_drive_probe() {
        assert!(!drive_roots().is_empty());
    }
}
