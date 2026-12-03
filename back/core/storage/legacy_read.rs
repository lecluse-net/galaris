//! Read opaque UUID resources from the legacy mounted stores.
//!
//! ID validation is separate from looking up row-owned content. An ID is not a
//! permission: the calling domain must select and authorize its source first.

use std::ffi::{CString, OsStr};
use std::fs::{File, OpenOptions};
use std::io::{self, Read};
use std::os::fd::{AsRawFd, FromRawFd};
use std::os::unix::{ffi::OsStrExt, fs::OpenOptionsExt};
use std::path::Path;

use crate::disk::canonical_uuid;

const LEGACY_ROOT: &str = "/data/memory";
const MANAGED_ROOT: &str = "/data/files";
// No content destined for PostgreSQL text can reach this size.
const POSTGRES_TEXT_LIMIT: u64 = 1_073_741_823;

pub fn native_resource_id(pointer: &str) -> Result<String, String> {
    let pointer = pointer.replace("urn:", "").replace("uuid:", "");
    let compact = pointer.trim_matches(['{', '}']).replace('-', "");
    if compact.len() != 32 || !compact.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return Err("Invalid native resource identifier".into());
    }
    let compact = compact.to_ascii_lowercase();
    Ok(format!(
        "{}-{}-{}-{}-{}",
        &compact[..8],
        &compact[8..12],
        &compact[12..16],
        &compact[16..20],
        &compact[20..]
    ))
}

pub fn read_native_text(id: &str) -> Result<String, String> {
    if !canonical_uuid(id) {
        return Err("Invalid native resource identifier".into());
    }
    match read_under(Path::new(LEGACY_ROOT), &[&id[..2], id])? {
        Some(text) => Ok(text),
        None => read_managed_text(id),
    }
}

pub fn read_managed_text(id: &str) -> Result<String, String> {
    if !canonical_uuid(id) {
        return Err("Invalid managed file identifier".into());
    }
    read_under(Path::new(MANAGED_ROOT), &[&id[..2], &id[2..4], id])?
        .ok_or_else(|| "Stored text resource is missing".into())
}

fn read_under(root: &Path, segments: &[&str]) -> Result<Option<String>, String> {
    let Some((name, directories)) = segments.split_last() else {
        return Err("Invalid stored resource address".into());
    };
    let root = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW)
        .open(root);
    let Some(mut directory) = optional_file(root)? else {
        return Ok(None);
    };
    for name in directories {
        let Some(nested) = optional_file(open_child(&directory, name, libc::O_DIRECTORY))? else {
            return Ok(None);
        };
        directory = nested;
    }
    let Some(file) = optional_file(open_child(&directory, name, libc::O_NONBLOCK))? else {
        return Ok(None);
    };
    let metadata = file.metadata().map_err(|error| file_error(&error))?;
    if !metadata.is_file() || metadata.len() > POSTGRES_TEXT_LIMIT {
        return Err("Stored text resource is not a supported regular file".into());
    }
    let mut buffer = Vec::new();
    file.take(POSTGRES_TEXT_LIMIT + 1)
        .read_to_end(&mut buffer)
        .map_err(|error| file_error(&error))?;
    if buffer.len() as u64 > POSTGRES_TEXT_LIMIT || buffer.contains(&0) {
        return Err("Stored resource cannot be represented as PostgreSQL text".into());
    }
    String::from_utf8(buffer)
        .map(Some)
        .map_err(|_| "Stored text resource is not valid UTF-8".into())
}

pub(super) fn open_child(root: &File, segment: impl AsRef<OsStr>, flags: libc::c_int) -> io::Result<File> {
    let segment = segment.as_ref().as_bytes();
    if segment.is_empty() || matches!(segment, b"." | b"..") || segment.contains(&b'/') {
        return Err(io::Error::other("expected one storage path component"));
    }
    let name = CString::new(segment)?;
    // SAFETY: the directory descriptor and name remain live during openat.
    let fd = unsafe {
        libc::openat(
            root.as_raw_fd(),
            name.as_ptr(),
            flags | libc::O_RDONLY | libc::O_CLOEXEC | libc::O_NOFOLLOW,
        )
    };
    if fd < 0 {
        Err(io::Error::last_os_error())
    } else {
        // SAFETY: a successful openat returns an owned fresh descriptor.
        Ok(unsafe { File::from_raw_fd(fd) })
    }
}

fn optional_file(file: io::Result<File>) -> Result<Option<File>, String> {
    match file {
        Ok(file) => Ok(Some(file)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(file_error(&error)),
    }
}

fn file_error(error: &io::Error) -> String {
    // Only the OS error is retained, never the resolved path, ID, or bytes.
    format!("Read stored text resource: {error}")
}
