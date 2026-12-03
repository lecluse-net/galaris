//! Directory-relative housekeeping for an explicitly owned, disposable cache.

use std::ffi::OsStr;
use std::fs::{self, File};
use std::io;
use std::os::fd::AsRawFd;
use std::os::unix::fs::MetadataExt;
use std::path::{Component, Path};

use crate::{legacy_read::open_child, migration_disk as disk};

#[derive(Clone, Copy)]
pub enum Sweep { Inspect, Remove }

/// Verify or retire regular files with domain-owned obsolete names. The root
/// or one of its parents may not exist on a volume with no captures yet.
/// Permission errors and symbolic links are not proof of an empty cache.
pub fn clean(
    root: &Path, namespace: &str, mode: Sweep, obsolete: impl Fn(&OsStr) -> bool,
) -> io::Result<bool> {
    let Some(root) = cache_root(root)? else { return Ok(true) };
    let Some(directory) = disk::optional(open_child(&root, namespace, libc::O_DIRECTORY))? else {
        return Ok(true);
    };
    let device = root.metadata()?.dev();
    walk(&directory, device, mode, &obsolete)
}

fn cache_root(path: &Path) -> io::Result<Option<File>> {
    let mut parts = path.components();
    if !matches!(parts.next(), Some(Component::RootDir)) {
        return Err(io::Error::other("preview cache root must be absolute"));
    }
    let mut parts = parts.peekable();
    if parts.peek().is_none() {
        return Err(io::Error::other("preview cache root must have a dedicated directory"));
    }
    let mut current = disk::root(Path::new("/"))?;
    for part in parts {
        let Component::Normal(name) = part else {
            return Err(io::Error::other("invalid preview cache root component"));
        };
        let Some(child) = disk::optional(open_child(&current, name, libc::O_DIRECTORY))? else {
            return Ok(None);
        };
        current = child;
    }
    Ok(Some(current))
}

fn walk(directory: &File, device: u64, mode: Sweep, obsolete: &impl Fn(&OsStr) -> bool) -> io::Result<bool> {
    if directory.metadata()?.dev() != device {
        return Err(io::Error::other("preview cache contains a foreign volume"));
    }
    // Enumerate the live directory descriptor through Linux procfs. Child
    // operations use that same descriptor and never resolve a scanned path.
    let mut changed = false;
    for entry in fs::read_dir(format!("/proc/self/fd/{}", directory.as_raw_fd()))? {
        let entry = entry?;
        let kind = entry.file_type()?;
        let name = entry.file_name();
        if kind.is_dir() {
            if let Some(child) = disk::optional(open_child(directory, &name, libc::O_DIRECTORY))?
                && !walk(&child, device, mode, obsolete)?
            {
                return Ok(false);
            }
        } else if kind.is_file() && obsolete(&name) {
            if matches!(mode, Sweep::Inspect) { return Ok(false); }
            if disk::optional(disk::unlink(directory, name))?.is_some() {
                changed = true;
            }
        }
    }
    if changed { directory.sync_all()?; }
    Ok(true)
}
