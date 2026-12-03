//! Directory-relative legacy migration IO. All child names are fixed or UUID-derived.

use std::ffi::{CString, OsStr};
use std::fs::{File, OpenOptions};
use std::io::{self, Read, Write};
use std::os::fd::{AsRawFd, FromRawFd};
use std::os::unix::{ffi::OsStrExt, fs::OpenOptionsExt};
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};

use sha2::{Digest, Sha256};

use crate::legacy_read::open_child;

#[derive(Debug, PartialEq, Eq, serde::Deserialize, serde::Serialize)]
pub(super) struct Fingerprint {
    pub size: u64,
    pub sha256: String,
}

pub(super) fn optional<T>(result: io::Result<T>) -> io::Result<Option<T>> {
    match result {
        Ok(value) => Ok(Some(value)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

pub(super) fn root(path: &Path) -> io::Result<File> {
    OpenOptions::new().read(true).custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW).open(path)
}

pub(super) fn regular(directory: &File, name: &str) -> io::Result<File> {
    let file = open_child(directory, name, libc::O_NONBLOCK)?;
    if !file.metadata()?.is_file() {
        return Err(io::Error::other("expected a regular file"));
    }
    Ok(file)
}

pub(super) fn descendant(root: &File, ancestors: &[&str], create: bool) -> io::Result<Option<File>> {
    let mut directory = root.try_clone()?;
    for segment in ancestors {
        let next = optional(open_child(&directory, segment, libc::O_DIRECTORY))?;
        directory = if let Some(next) = next {
            next
        } else if create {
            let name = CString::new(*segment)?;
            // SAFETY: name and directory descriptor remain live for the call.
            let result = unsafe { libc::mkdirat(directory.as_raw_fd(), name.as_ptr(), 0o750) };
            if result != 0 {
                let error = io::Error::last_os_error();
                if error.kind() != io::ErrorKind::AlreadyExists {
                    return Err(error);
                }
            }
            open_child(&directory, segment, libc::O_DIRECTORY)?
        } else {
            return Ok(None);
        };
    }
    Ok(Some(directory))
}

pub(super) fn sync_ancestors(root: &File, ancestors: &[&str]) -> io::Result<()> {
    for depth in (0..=ancestors.len()).rev() {
        if let Some(directory) = descendant(root, &ancestors[..depth], false)? {
            directory.sync_all()?;
        }
    }
    Ok(())
}

pub(super) fn fingerprint(source: File, max_size: u64) -> io::Result<Fingerprint> {
    let mut reader = source.take(max_size.saturating_add(1));
    let mut digest = Sha256::new();
    let size = io::copy(&mut reader, &mut digest)?;
    Ok(Fingerprint { size, sha256: format!("{:x}", digest.finalize()) })
}

pub(super) fn copy_verified(source: File, output: &mut File, expected: &Fingerprint) -> io::Result<()> {
    let mut reader = source.take(expected.size.saturating_add(1));
    if io::copy(&mut reader, output)? != expected.size {
        return Err(io::Error::other("legacy source size changed during transfer"));
    }
    Ok(())
}

pub(super) fn unlink(directory: &File, name: impl AsRef<OsStr>) -> io::Result<()> {
    let name = name.as_ref().as_bytes();
    if name.is_empty() || matches!(name, b"." | b"..") || name.contains(&b'/') {
        return Err(io::Error::other("expected one storage path component"));
    }
    let name = CString::new(name)?;
    // SAFETY: the live directory and C string contain a single component.
    let result = unsafe { libc::unlinkat(directory.as_raw_fd(), name.as_ptr(), 0) };
    if result == 0 { Ok(()) } else { Err(io::Error::last_os_error()) }
}

/// Stage only in the destination directory. The caller verifies/stages bytes
/// before this link can become visible; an earlier final entry is never replaced.
pub(super) fn publish(
    directory: &File, destination: &str, write: impl FnOnce(&mut File, &str) -> io::Result<()>,
) -> io::Result<()> {
    let (mut output, temporary) = temporary(directory)?;
    let result = (|| {
        write(&mut output, &temporary)?;
        output.sync_all()?;
        let source = CString::new(temporary.as_str())?;
        let destination = CString::new(destination)?;
        let fd = directory.as_raw_fd();
        // SAFETY: both names and the referenced directory are live for linkat.
        let result = unsafe { libc::linkat(fd, source.as_ptr(), fd, destination.as_ptr(), 0) };
        if result == 0 {
            Ok(())
        } else {
            let error = io::Error::last_os_error();
            // The caller must verify the winning entry before using it.
            if error.kind() == io::ErrorKind::AlreadyExists { Ok(()) } else { Err(error) }
        }
    })();
    let removed = unlink(directory, &temporary);
    let synced = directory.sync_all();
    result.and(removed).and(synced)
}

fn temporary(directory: &File) -> io::Result<(File, String)> {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    loop {
        let number = NEXT.fetch_add(1, Ordering::Relaxed);
        let name = format!(".migration-{}-{number}.part", std::process::id());
        let component = CString::new(name.as_str())?;
        // SAFETY: fd and component are live, and a successful openat returns an owned descriptor.
        let fd = unsafe {
            libc::openat(directory.as_raw_fd(), component.as_ptr(),
                libc::O_WRONLY | libc::O_CLOEXEC | libc::O_EXCL | libc::O_CREAT | libc::O_NOFOLLOW, 0o600)
        };
        if fd >= 0 {
            // SAFETY: the returned descriptor is fresh and uniquely owned.
            return Ok((unsafe { File::from_raw_fd(fd) }, name));
        }
        let error = io::Error::last_os_error();
        if error.kind() != io::ErrorKind::AlreadyExists {
            return Err(error);
        }
    }
}

pub(super) fn write_json(file: &mut File, value: &impl serde::Serialize) -> io::Result<()> {
    serde_json::to_writer(&mut *file, value).map_err(|_| io::Error::other("encode migration manifest"))?;
    file.flush()
}
