//! Reconcile only the two retired Chat file layouts. A scan is evidence of
//! identity and age, never authority to remove a live attachment.
use super::{BENEATH, DiskError, open_path, open_root, unlink_same_entry};
use std::{
    fs::{self, File, Metadata},
    io,
    os::{fd::AsRawFd, unix::fs::MetadataExt},
    path::Path,
    time::{Duration, SystemTime},
};
use uuid::Uuid;

const LOCK: &[u8] = b".capacity.lock";
const HOUR: Duration = Duration::from_secs(3600);
const DAY: Duration = Duration::from_secs(86400);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Root {
    device: u64,
    inode: u64,
    mount: u64,
}

impl Root {
    fn identify(dir: &File) -> Result<Self, DiskError> {
        let metadata = dir.metadata()?;
        // A bind mount can preserve st_dev and st_ino. Compare the Linux mount
        // identity too, without resolving the configured path again.
        let info = fs::read_to_string(format!("/proc/self/fdinfo/{}", dir.as_raw_fd()))?;
        let mount = info
            .lines()
            .find_map(|line| line.strip_prefix("mnt_id:")?.trim().parse().ok())
            .ok_or(DiskError::Unavailable)?;
        Ok(Self {
            device: metadata.dev(),
            inode: metadata.ino(),
            mount,
        })
    }
}

#[derive(Clone, Debug)]
pub(crate) struct Candidate {
    pub(crate) id: Option<Uuid>,
    root: Root,
    directory: String,
    parent: u64,
    name: String,
    identity: Metadata,
}

fn stale(error: &DiskError) -> bool {
    matches!(error,DiskError::Io(e) if matches!(e.raw_os_error(),
        Some(libc::ENOENT|libc::ENOTDIR|libc::ELOOP|libc::EXDEV|libc::ESTALE)))
}

fn child(dir: &File, name: &str, flags: i32) -> Result<Option<File>, DiskError> {
    match open_path(dir.as_raw_fd(), name.as_bytes(), flags, BENEATH, 0) {
        Ok(file) => Ok(Some(file)),
        Err(error) if stale(&error) => Ok(None),
        Err(error) => Err(error),
    }
}

fn entries(dir: &File) -> io::Result<fs::ReadDir> {
    fs::read_dir(format!("/proc/self/fd/{}", dir.as_raw_fd()))
}

const DIRECTORY: i32 = libc::O_RDONLY | libc::O_DIRECTORY;

pub(crate) fn scan(root: &Path, now: SystemTime) -> Result<Vec<Candidate>, DiskError> {
    let dir = open_root(root)?;
    let root = Root::identify(&dir)?;
    let mut result = Vec::new();
    let mut visit = |directory: &str, shard: Option<&str>| -> Result<(), DiskError> {
        let Some(folder) = child(&dir, directory, DIRECTORY)? else {
            return Ok(());
        };
        let parent = folder.metadata()?.ino();
        for entry in entries(&folder)? {
            let Ok(name) = entry?.file_name().into_string() else {
                continue;
            };
            let (id, threshold) = match shard {
                Some(prefix) => {
                    if !matches!(name.len(), 32 | 36) || !name.starts_with(prefix) {
                        continue;
                    }
                    let Ok(id) = Uuid::parse_str(&name) else {
                        continue;
                    };
                    (Some(id), DAY)
                }
                None if name.ends_with(".part") => (None, HOUR),
                None => continue,
            };
            // O_PATH inspects a possible FIFO or device without opening it for I/O.
            let Some(file) = child(&folder, &name, libc::O_PATH)? else {
                continue;
            };
            let identity = file.metadata()?;
            if !identity.is_file()
                || identity.nlink() != 1
                || !now
                    .duration_since(identity.modified()?)
                    .is_ok_and(|age| age > threshold)
            {
                continue;
            }
            result.push(Candidate {
                id,
                root,
                directory: directory.to_owned(),
                parent,
                name,
                identity,
            });
        }
        Ok(())
    };
    visit(".staging", None)?;
    visit("staging", None)?;
    if let Some(attachments) = child(&dir, "attachments", DIRECTORY)? {
        for entry in entries(&attachments)? {
            let Ok(prefix) = entry?.file_name().into_string() else {
                continue;
            };
            if prefix.len() == 2 && prefix.bytes().all(|c| c.is_ascii_hexdigit()) {
                visit(&format!("attachments/{prefix}"), Some(&prefix))?;
            }
        }
    }
    Ok(result)
}

fn lock_identity(dir: &File) -> Result<Metadata, DiskError> {
    let lock = open_path(dir.as_raw_fd(), LOCK, libc::O_PATH, BENEATH, 0)?;
    let metadata = lock.metadata()?;
    if !metadata.is_file() || metadata.nlink() != 1 {
        return Err(DiskError::Unavailable);
    }
    Ok(metadata)
}

fn capacity_lock(dir: &File) -> Result<File, DiskError> {
    let before = lock_identity(dir)?;
    let file = open_path(
        dir.as_raw_fd(),
        LOCK,
        libc::O_RDONLY | libc::O_NONBLOCK | libc::O_NOCTTY,
        BENEATH,
        0,
    )?;
    let locked = file.metadata()?;
    if !locked.is_file() || locked.nlink() != 1 || locked.ino() != before.ino() {
        return Err(DiskError::Mismatch);
    }
    // Python and Rust writers use flock on this same inode. A busy cleaner
    // defers to the next pass instead of waiting while holding database locks.
    file.try_lock().map_err(io::Error::from)?;
    if lock_identity(dir)?.ino() != locked.ino() {
        return Err(DiskError::Mismatch);
    }
    Ok(file)
}

pub(crate) fn remove(root: &Path, candidates: &[Candidate]) -> Result<usize, DiskError> {
    if candidates.is_empty() {
        return Ok(0);
    }
    let dir = open_root(root)?;
    let identity = Root::identify(&dir)?;
    if candidates.iter().any(|entry| entry.root != identity) {
        return Err(DiskError::Mismatch);
    }
    let lock = capacity_lock(&dir)?;
    let locked = lock.metadata()?.ino();
    let mut removed = 0;
    for entry in candidates {
        let Some(folder) = child(&dir, &entry.directory, DIRECTORY)? else {
            continue;
        };
        if folder.metadata()?.ino() != entry.parent {
            continue;
        }
        // Reopening with NO_XDEV also excludes a newly bound file mount.
        let Some(_file) = child(&folder, &entry.name, libc::O_PATH)? else {
            continue;
        };
        if lock_identity(&dir)?.ino() != locked {
            return Err(DiskError::Mismatch);
        }
        match unlink_same_entry(&folder, &entry.name, &entry.identity) {
            Ok(true) => removed += 1,
            Ok(false) | Err(DiskError::Mismatch) => {}
            Err(error) if stale(&error) => {}
            Err(error) => return Err(error),
        }
    }
    Ok(removed)
}
