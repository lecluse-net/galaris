//! Linux descriptor-relative storage. No input, attempt or provider field is
//! interpreted as a path. All writers, including the stream, share the same
//! directory lock for capacity checks and the ensuing filesystem changes.
use std::{
    ffi::CString,
    fs::{self, DirBuilder, File},
    io::{self, Write},
    os::{
        fd::AsRawFd,
        unix::fs::{DirBuilderExt, MetadataExt},
    },
    path::{Path, PathBuf},
    sync::Mutex,
    time::{Duration, Instant},
};

use uuid::Uuid;

use super::StoreError;
use crate::core::storage::{DiskError, link_anonymous, open_path, open_root};

const BENEATH: u64 = libc::RESOLVE_BENEATH | libc::RESOLVE_NO_XDEV;
pub(super) const MAX_FILES: usize = 2048;
pub(super) const RUN_BYTES: u64 = 128 * 1024 * 1024;
const DISK_RESERVE: u64 = 128 * 1024 * 1024;
// All runs share the same mount. Account for other pending writes without
// holding a cross-run lock over file I/O or sync.
static PENDING: Mutex<u64> = Mutex::new(0);

pub(crate) struct Reservation(u64);

impl Drop for Reservation {
    fn drop(&mut self) {
        *PENDING.lock().unwrap_or_else(|e| e.into_inner()) -= self.0;
    }
}

fn fits(total: u64, free: u64, pending: u64, extra: u64) -> bool {
    free.checked_sub(pending)
        .and_then(|left| left.checked_sub(extra))
        .is_some_and(|left| left >= DISK_RESERVE.min(total / 20))
}

#[test]
fn disk_reserve_tracks_pending_writes_and_scales_to_small_volumes() {
    assert!(fits(1000, 100, 25, 25));
    assert!(!fits(1000, 100, 25, 26));
    assert!(fits(u64::MAX, DISK_RESERVE * 3, 0, DISK_RESERVE * 2));
    assert!(!fits(u64::MAX, u64::MAX, 1, u64::MAX));
}

pub(super) fn root() -> Result<File, StoreError> {
    let root = open_root(Path::new("/data/runs")).map_err(|_| StoreError::storage())?;
    if root.metadata().map_err(|_| StoreError::storage())?.mode() & 0o777 != 0o700 {
        return Err(StoreError::storage());
    }
    Ok(root)
}

pub(super) fn descriptor(file: &File) -> PathBuf {
    format!("/proc/self/fd/{}", file.as_raw_fd()).into()
}

pub(crate) struct RunDir(File);

pub(crate) fn directory(run: Uuid) -> Result<RunDir, StoreError> {
    RunDir::acquire(run, true)
}

impl RunDir {
    pub(crate) fn existing(run: Uuid) -> Result<Self, StoreError> {
        Self::acquire(run, false)
    }

    fn acquire(run: Uuid, create: bool) -> Result<Self, StoreError> {
        if run.is_nil() {
            return Err(StoreError::storage());
        }
        let parent = root()?;
        let name = run.to_string();
        let target = descriptor(&parent).join(&name);
        if create {
            match DirBuilder::new().mode(0o700).create(&target) {
                Ok(()) => {}
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
                Err(_) => return Err(StoreError::storage()),
            }
            // Another writer may still be syncing a just-created directory
            // or have failed at this step. Confirm the parent entry ourselves.
            parent.sync_all().map_err(|_| StoreError::storage())?;
        }
        let dir = open_path(
            parent.as_raw_fd(),
            name.as_bytes(),
            libc::O_RDONLY | libc::O_DIRECTORY,
            BENEATH,
            0,
        )
        .map_err(|_| StoreError::storage())?;
        // Do not strand a worker or its SQL transaction behind a stuck writer.
        let started = Instant::now();
        while let Err(error) = dir.try_lock() {
            if io::Error::from(error).kind() != io::ErrorKind::WouldBlock
                || started.elapsed() >= Duration::from_secs(2)
            {
                return Err(StoreError::storage());
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        let meta = dir.metadata().map_err(|_| StoreError::storage())?;
        // A concurrent orphan sweep can remove a directory between opening
        // and acquiring the lock. Never publish to an unlinked directory.
        if meta.mode() & 0o777 != 0o700
            || meta.nlink() == 0
            || fs::symlink_metadata(&target)
                .map_err(|_| StoreError::storage())?
                .ino()
                != meta.ino()
        {
            return Err(StoreError::storage());
        }
        Ok(Self(dir))
    }

    pub(crate) fn path(&self) -> PathBuf {
        descriptor(&self.0)
    }

    pub(crate) fn sync(&self) -> Result<(), StoreError> {
        self.0.sync_all().map_err(|_| StoreError::storage())
    }

    /// Only the journal can append. JSON objects always use anonymous
    /// staging followed by a non-replacing link.
    pub(crate) fn open(&self, name: &str, create_append: bool) -> Result<Option<File>, StoreError> {
        if name.contains('/')
            || matches!(name, "" | "." | "..")
            || (create_append && !matches!(name.rsplit_once('.'), Some((_, "idx" | "ndjson"))))
        {
            return Err(StoreError::storage());
        }
        let extra = if create_append {
            libc::O_RDWR | libc::O_APPEND
        } else {
            libc::O_RDONLY
        };
        let flags = extra | libc::O_NONBLOCK | libc::O_NOCTTY;
        let file = match open_path(self.0.as_raw_fd(), name.as_bytes(), flags, BENEATH, 0) {
            Ok(file) => file,
            Err(DiskError::Io(e)) if e.kind() == io::ErrorKind::NotFound => {
                if !create_append {
                    return Ok(None);
                }
                self.reserve(0)?;
                open_path(
                    self.0.as_raw_fd(),
                    name.as_bytes(),
                    flags | libc::O_CREAT | libc::O_EXCL,
                    BENEATH,
                    0o600,
                )
                .map_err(|_| StoreError::storage())?
            }
            Err(_) => return Err(StoreError::storage()),
        };
        let meta = file.metadata().map_err(|_| StoreError::storage())?;
        if !meta.is_file() || meta.nlink() != 1 || meta.mode() & 0o777 != 0o600 {
            return Err(StoreError::storage());
        }
        Ok(Some(file))
    }

    /// Include journals and earlier attempts. Recount under the lock so
    /// another process or a crash cannot leave a stale allowance. Leave
    /// space for other services even on small, dedicated volumes.
    pub(crate) fn reserve(&self, extra: u64) -> Result<Reservation, StoreError> {
        let mut available = RUN_BYTES
            .checked_sub(extra)
            .ok_or_else(StoreError::storage)?;
        for (index, entry) in fs::read_dir(self.path())
            .map_err(|_| StoreError::storage())?
            .enumerate()
        {
            let meta = entry
                .and_then(|e| e.metadata())
                .map_err(|_| StoreError::storage())?;
            if index >= MAX_FILES - 1 || !meta.is_file() || meta.nlink() != 1 {
                return Err(StoreError::storage());
            }
            available = available
                .checked_sub(meta.len())
                .ok_or_else(StoreError::storage)?;
        }
        let mut pending = PENDING.lock().unwrap_or_else(|e| e.into_inner());
        let mut stat = std::mem::MaybeUninit::<libc::statvfs>::uninit();
        // SAFETY: the live directory descriptor backs this volume. Only a
        // successful call initializes the statvfs record.
        if unsafe { libc::fstatvfs(self.0.as_raw_fd(), stat.as_mut_ptr()) } != 0 {
            return Err(StoreError::storage());
        }
        let stat = unsafe { stat.assume_init() };
        let total = stat.f_blocks.saturating_mul(stat.f_frsize);
        let free = stat.f_bavail.saturating_mul(stat.f_frsize);
        if !fits(total, free, *pending, extra) {
            return Err(StoreError::storage());
        }
        *pending += extra;
        Ok(Reservation(extra))
    }

    pub(super) fn publish(&self, name: &str, bytes: &[u8]) -> Result<(), StoreError> {
        let _space = self.reserve(bytes.len() as u64)?;
        let mut staged = open_path(
            self.0.as_raw_fd(),
            b".",
            libc::O_TMPFILE | libc::O_WRONLY,
            BENEATH,
            0o600,
        )
        .map_err(|_| StoreError::storage())?;
        staged
            .write_all(bytes)
            .and_then(|_| staged.sync_all())
            .map_err(|_| StoreError::storage())?;
        let name = CString::new(name).map_err(|_| StoreError::storage())?;
        link_anonymous(&staged, &self.0, &name).map_err(|_| StoreError::storage())
    }
}
