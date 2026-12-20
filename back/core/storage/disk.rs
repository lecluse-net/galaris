//! Descriptor-based I/O for the existing immutable file store.
use std::{
    ffi::CString,
    fs::File,
    io::{self, Read, Write},
    os::{
        fd::{AsRawFd, FromRawFd},
        unix::{ffi::OsStrExt, fs::MetadataExt},
    },
    path::{Component, Path},
    sync::LazyLock,
};

use crate::core::params::RESOURCE_LIMIT_SQL;
use sha2::{Digest, Sha256};
use sqlx::PgConnection;
pub(crate) mod chat;
mod memory;
pub(crate) use memory::read_memory_resource;
mod staging;
pub(crate) use staging::StagedFile;
use uuid::Uuid;

const BENEATH: u64 = libc::RESOLVE_BENEATH | libc::RESOLVE_NO_XDEV;
const LEGACY_MARKER: &[u8] = b".memory-store-uuid";

#[derive(Debug)]
pub(crate) enum DiskError {
    Database(sqlx::Error),
    Unavailable,
    Mismatch,
    Io(io::Error),
}

impl From<sqlx::Error> for DiskError {
    fn from(error: sqlx::Error) -> Self {
        Self::Database(error)
    }
}

impl From<io::Error> for DiskError {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}

pub(crate) fn file_key(id: Uuid) -> String {
    let simple = id.simple().to_string();
    format!("{}/{}/{id}", &simple[..2], &simple[2..4])
}

const DEFAULT_RESOURCE_LIMIT: i64 = 100_000_000;

pub(crate) fn parse_resource_limit(limit: Option<String>) -> i64 {
    limit
        .and_then(|value| value.trim().parse::<i64>().ok())
        .filter(|value| *value >= 1024)
        .unwrap_or(DEFAULT_RESOURCE_LIMIT)
}

/// Read a live file whose exact identity the owning domain has already authorized.
pub(crate) async fn read_immutable_file(
    db: &mut PgConnection,
    path: &Path,
    id: Uuid,
) -> Result<Vec<u8>, DiskError> {
    read_managed(db, path, id, None, None).await
}

async fn read_managed(
    db: &mut PgConnection,
    path: &Path,
    id: Uuid,
    known_limit: Option<i64>,
    expected_hash: Option<&str>,
) -> Result<Vec<u8>, DiskError> {
    static SOURCE: LazyLock<String> = LazyLock::new(|| format!(
        "SELECT s.id, f.storage_key, f.size_bytes, f.sha256,
                CASE WHEN $2 THEN ({RESOURCE_LIMIT_SQL}) END
         FROM public.files f JOIN public.file_stores s ON s.code=f.backend
         WHERE f.id=$1 AND f.backend='disk' AND f.deleted_at IS NULL AND f.purged_at IS NULL"
    ));
    let (store_id, stored_key, size, hash, raw): (Uuid, String, i64, String, Option<String>) =
        sqlx::query_as(&SOURCE)
            .bind(id)
            .bind(known_limit.is_none())
            .fetch_optional(db)
            .await?
            .ok_or(DiskError::Unavailable)?;
    let limit = known_limit.unwrap_or_else(|| parse_resource_limit(raw));
    // Older memory revisions survive reductions in the current write limit.
    let limit = if expected_hash.is_some() { limit.max(DEFAULT_RESOURCE_LIMIT) } else { limit };
    let key = file_key(id);
    if stored_key != key || size < 0 || size > limit || expected_hash.is_some_and(|h| h != hash) {
        return Err(DiskError::Mismatch);
    }
    DiskIdentity { path: path.to_path_buf(), id: store_id }
        .read_verified(id, size as u64, &hash)
        .await
}

fn read_verified(file: File, size: u64, hash: &str) -> Result<Vec<u8>, DiskError> {
    let mut bytes = Vec::new();
    file.take(size.saturating_add(1)).read_to_end(&mut bytes)?;
    if bytes.len() as u64 != size || hex::encode(Sha256::digest(&bytes)) != hash {
        return Err(DiskError::Mismatch);
    }
    Ok(bytes)
}

/// Lock both identities through the caller's mutation and compare all bytes.
pub(crate) async fn verify_disk_file(
    db: &mut PgConnection,
    path: &Path,
    file: Uuid,
) -> Result<bool, DiskError> {
    let (id, key, size, hash): (Uuid, String, i64, String) = sqlx::query_as(
        "SELECT s.id,f.storage_key,f.size_bytes,f.sha256
         FROM public.files f JOIN public.file_stores s ON s.code=f.backend
         WHERE f.id=$1 AND f.backend='disk' AND f.deleted_at IS NULL AND f.purged_at IS NULL
         FOR SHARE OF f,s",
    )
    .bind(file)
    .fetch_optional(db)
    .await?
    .ok_or(DiskError::Unavailable)?;
    let mut digest = [0; 32];
    let Ok(size) = usize::try_from(size) else { return Ok(false) };
    if key != file_key(file) || hex::decode_to_slice(hash, &mut digest).is_err() {
        return Ok(false);
    }
    DiskIdentity { path: path.to_owned(), id }.verify(file, size, digest).await
}

#[derive(Clone)]
pub(crate) struct DiskIdentity {
    path: std::path::PathBuf,
    id: Uuid,
}

impl DiskIdentity {
    /// Fetch the live quota with the volume lock. The caller applies its
    /// domain's size policy and repeats admission after long transfers.
    pub(crate) async fn select_with_limit(
        db: &mut PgConnection,
        path: &Path,
    ) -> Result<(Self, Option<String>), DiskError> {
        static SQL: LazyLock<String> = LazyLock::new(|| format!(
            "SELECT id, ({RESOURCE_LIMIT_SQL}) FROM public.file_stores WHERE code='disk' FOR SHARE"
        ));
        let (id, limit) = sqlx::query_as(&SQL)
            .fetch_optional(db)
            .await?
            .ok_or(DiskError::Unavailable)?;
        Ok((Self { path: path.to_owned(), id }, limit))
    }

    pub(crate) async fn select(db: &mut PgConnection, path: &Path) -> Result<Self, DiskError> {
        let id =
            sqlx::query_scalar("SELECT id FROM public.file_stores WHERE code='disk' FOR SHARE")
                .fetch_optional(db)
                .await?
                .ok_or(DiskError::Unavailable)?;
        Ok(Self {
            path: path.to_path_buf(),
            id,
        })
    }

    /// Check the exact store and anonymous staging primitive used by `publish`.
    /// Dropping the descriptor leaves no named file or identity change.
    pub(crate) async fn check_writable(self) -> Result<(), DiskError> {
        tokio::task::spawn_blocking(move || {
            let root = root(&self.path, self.id)?;
            drop(anonymous_stage(&root)?);
            Ok(())
        })
        .await
        .map_err(|_| DiskError::Unavailable)?
    }

    pub(crate) async fn publish(
        self,
        file: Uuid,
        bytes: Vec<u8>,
        digest: [u8; 32],
    ) -> Result<(), DiskError> {
        tokio::task::spawn_blocking(move || {
            let root = root(&self.path, self.id)?;
            publish(&root, file, &bytes, digest)
        })
        .await
        .map_err(|_| DiskError::Unavailable)?
    }

    pub(crate) async fn verify(
        self,
        file: Uuid,
        size: usize,
        digest: [u8; 32],
    ) -> Result<bool, DiskError> {
        tokio::task::spawn_blocking(move || {
            let root = root(&self.path, self.id)?;
            matches_file(
                &open_file(&root, file_key(file).as_bytes())?,
                size as u64,
                digest,
            )
        })
        .await
        .map_err(|_| DiskError::Unavailable)?
    }

    pub(super) async fn verify_binding(self) -> Result<(), DiskError> {
        tokio::task::spawn_blocking(move || root(&self.path, self.id).map(drop))
            .await
            .map_err(|_| DiskError::Unavailable)?
    }

    /// The caller holds the lock on a committed, unreferenced tombstone.
    pub(super) async fn unlink_verified(
        self,
        id: Uuid,
        size: u64,
        digest: [u8; 32],
    ) -> Result<bool, DiskError> {
        tokio::task::spawn_blocking(move || {
            unlink_managed(&root(&self.path, self.id)?, id, size, digest)
        })
        .await
        .map_err(|_| DiskError::Unavailable)?
    }

    fn open_checked(&self, id: Uuid, size: u64) -> Result<File, DiskError> {
        let file = open_file(&root(&self.path, self.id)?, file_key(id).as_bytes())?;
        if file.metadata()?.len() != size {
            return Err(DiskError::Mismatch);
        }
        Ok(file)
    }

    /// The caller has authorized the exact identity, checked its storage key
    /// and applied the live resource limit. Recheck the volume on every open.
    pub(crate) async fn read_verified(
        &self,
        id: Uuid,
        size: u64,
        hash: &str,
    ) -> Result<Vec<u8>, DiskError> {
        let disk = self.clone();
        let hash = hash.to_owned();
        tokio::task::spawn_blocking(move || read_verified(disk.open_checked(id, size)?, size, &hash))
            .await
            .map_err(|_| DiskError::Unavailable)?
    }

    /// Open an authorized immutable identity for bounded streaming. The caller
    /// has already locked and checked the file manifest in its transaction.
    pub(crate) async fn open_for_stream(self, id: Uuid, size: u64) -> Result<File, DiskError> {
        tokio::task::spawn_blocking(move || self.open_checked(id, size))
            .await
            .map_err(|_| DiskError::Unavailable)?
    }
}

pub(super) fn root(path: &Path, id: Uuid) -> Result<File, DiskError> {
    let root = open_root(path)?;
    let mut marker_value = String::new();
    open_file(&root, b".store-uuid")?
        .take(65)
        .read_to_string(&mut marker_value)?;
    if marker_value.len() > 64 || marker_value.trim() != id.to_string() {
        return Err(DiskError::Unavailable);
    }
    Ok(root)
}

pub(crate) fn open_root(path: &Path) -> Result<File, DiskError> {
    if !path.is_absolute() || path.components().any(|part| part == Component::ParentDir) {
        return Err(DiskError::Unavailable);
    }
    open_path(
        libc::AT_FDCWD,
        path.as_os_str().as_bytes(),
        libc::O_RDONLY | libc::O_DIRECTORY,
        0,
        0,
    )
}

pub(crate) fn bind_writable_legacy_root(
    path: &Path,
    expected: Option<Uuid>,
    evidence: &[Uuid],
) -> Result<Uuid, DiskError> {
    let dir = open_root(path)?;
    match open_file(&dir, b".store-uuid") {
        Err(DiskError::Io(error)) if error.kind() == io::ErrorKind::NotFound => {}
        _ => return Err(DiskError::Unavailable),
    }
    // The fd is a live directory handle. Check as the backend user.
    let writable = unsafe {
        libc::faccessat(dir.as_raw_fd(), c".".as_ptr(), libc::W_OK | libc::X_OK, libc::AT_EACCESS)
    };
    if writable != 0 {
        return Err(io::Error::last_os_error().into());
    }
    let existing = legacy_marker(&dir)?;
    if let Some(expected) = expected {
        return (existing == Some(expected)).then_some(expected).ok_or(DiskError::Mismatch);
    }
    // On first use, verify all known legacy locators. A partial backup is
    // not evidence that the files missing from it are already erased.
    if !evidence.iter().all(|id| {
        let id = id.to_string();
        open_file(&dir, format!("{}/{id}", &id[..2]).as_bytes()).is_ok()
    }) {
        return Err(DiskError::Mismatch);
    }
    let id = existing.unwrap_or_else(Uuid::new_v4);
    if existing.is_none() {
        let mut marker = anonymous_stage(&dir)?;
        marker.write_all(id.to_string().as_bytes())?;
        marker.sync_all()?;
        let name = CString::new(LEGACY_MARKER).expect("marker name is ASCII");
        link_anonymous(&marker, &dir, &name)?;
    }
    dir.sync_all()?;
    Ok(id)
}

fn legacy_marker(dir: &File) -> Result<Option<Uuid>, DiskError> {
    let marker = match open_file(dir, LEGACY_MARKER) {
        Ok(file) => file,
        Err(DiskError::Io(error)) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    let mut value = String::new();
    marker.take(65).read_to_string(&mut value)?;
    let id = Uuid::parse_str(&value).map_err(|_| DiskError::Mismatch)?;
    if id.to_string() != value {
        return Err(DiskError::Mismatch);
    }
    Ok(Some(id))
}

fn matches_file(file: &File, size: u64, digest: [u8; 32]) -> Result<bool, DiskError> {
    if file.metadata()?.len() != size {
        return Ok(false);
    }
    let mut limited = file.take(size.saturating_add(1));
    let mut actual = Sha256::new();
    let count = io::copy(&mut limited, &mut actual)?;
    Ok(count == size
        && bool::from(subtle::ConstantTimeEq::ct_eq(
            actual.finalize().as_slice(),
            &digest,
        )))
}

/// A missing entry counts as an interrupted unlink only below a verified
/// store marker. In that case fsync the deepest directory that remains.
fn unlink_managed(root: &File, id: Uuid, size: u64, digest: [u8; 32]) -> Result<bool, DiskError> {
    fn existing_shard(parent: &File, name: &[u8]) -> Result<Option<File>, DiskError> {
        match open_path(
            parent.as_raw_fd(),
            name,
            libc::O_RDONLY | libc::O_DIRECTORY,
            BENEATH,
            0,
        ) {
            Ok(directory) => Ok(Some(directory)),
            Err(DiskError::Io(error)) if error.kind() == io::ErrorKind::NotFound => {
                parent.sync_all()?;
                Ok(None)
            }
            Err(error) => Err(error),
        }
    }
    let name = id.to_string();
    let Some(first) = existing_shard(root, &name.as_bytes()[..2])? else {
        return Ok(false);
    };
    let Some(shard) = existing_shard(&first, &name.as_bytes()[2..4])? else {
        return Ok(false);
    };
    let file = match open_file(&shard, name.as_bytes()) {
        Ok(file) => file,
        Err(DiskError::Io(error)) if error.kind() == io::ErrorKind::NotFound => {
            shard.sync_all()?;
            return Ok(false);
        }
        Err(error) => return Err(error),
    };
    let identity = file.metadata()?;
    if identity.nlink() != 1 || !matches_file(&file, size, digest)? {
        return Err(DiskError::Mismatch);
    }
    unlink_same_entry(&shard, &name, &identity)
}

fn open_shard(parent: &File, name: &str) -> Result<File, DiskError> {
    let name = CString::new(name).expect("UUID shard is ASCII");
    // The parent descriptor is already confined to the store.
    let result = unsafe { libc::mkdirat(parent.as_raw_fd(), name.as_ptr(), 0o750) };
    if result < 0 {
        let error = io::Error::last_os_error();
        if error.kind() != io::ErrorKind::AlreadyExists {
            return Err(error.into());
        }
    }
    // A racing replacement cannot redirect this descriptor to another store.
    let shard = open_path(
        parent.as_raw_fd(),
        name.as_bytes(),
        libc::O_RDONLY | libc::O_DIRECTORY,
        BENEATH,
        0,
    )?;
    parent.sync_all()?;
    Ok(shard)
}

fn anonymous_stage(directory: &File) -> Result<File, DiskError> {
    open_path(
        directory.as_raw_fd(),
        b".",
        libc::O_TMPFILE | libc::O_WRONLY,
        BENEATH,
        0o640,
    )
}

fn publish(root: &File, id: Uuid, bytes: &[u8], digest: [u8; 32]) -> Result<(), DiskError> {
    let simple = id.simple().to_string();
    let shard = open_shard(&open_shard(root, &simple[..2])?, &simple[2..4])?;
    let name = CString::new(id.to_string()).expect("UUID is ASCII");
    // Reconcile exactly the same bytes after a lost database commit.
    match open_file(&shard, name.as_bytes()) {
        Ok(existing) => {
            if !matches_file(&existing, bytes.len() as u64, digest)? {
                return Err(DiskError::Mismatch);
            }
            shard.sync_all()?;
            return Ok(());
        }
        Err(DiskError::Io(error)) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error),
    }
    // The anonymous staging inode is not published by cancellation or a crash.
    let mut source = anonymous_stage(&shard)?;
    source.write_all(bytes)?;
    source.sync_all()?;
    if let Err(error) = link_anonymous(&source, &shard, &name) {
        if error.kind() != io::ErrorKind::AlreadyExists {
            return Err(error.into());
        }
        if !matches_file(
            &open_file(&shard, name.as_bytes())?,
            bytes.len() as u64,
            digest,
        )? {
            return Err(DiskError::Mismatch);
        }
    }
    shard.sync_all()?;
    Ok(())
}

pub(crate) fn link_anonymous(source: &File, directory: &File, name: &std::ffi::CStr) -> io::Result<()> {
    let fd_path = CString::new(format!("/proc/self/fd/{}", source.as_raw_fd()))
        .expect("descriptor path is ASCII");
    // Follow this owned kernel descriptor to publish without replacement.
    let result = unsafe {
        libc::linkat(
            libc::AT_FDCWD, fd_path.as_ptr(), directory.as_raw_fd(), name.as_ptr(), libc::AT_SYMLINK_FOLLOW,
        )
    };
    if result < 0 { Err(io::Error::last_os_error()) } else { Ok(()) }
}

pub(super) fn open_file(root: &File, name: &[u8]) -> Result<File, DiskError> {
    let file = open_path(
        root.as_raw_fd(),
        name,
        libc::O_RDONLY | libc::O_NONBLOCK | libc::O_NOCTTY,
        BENEATH,
        0,
    )?;
    if !file.metadata()?.is_file() {
        return Err(DiskError::Unavailable);
    }
    Ok(file)
}

pub(crate) fn open_path(
    directory: i32,
    path: &[u8],
    flags: i32,
    resolve: u64,
    mode: u64,
) -> Result<File, DiskError> {
    let path = CString::new(path).map_err(|_| DiskError::Unavailable)?;
    let mut how: libc::open_how = unsafe { std::mem::zeroed() };
    how.flags = (flags | libc::O_CLOEXEC) as u64;
    how.mode = mode;
    how.resolve = resolve | libc::RESOLVE_NO_SYMLINKS | libc::RESOLVE_NO_MAGICLINKS;
    let descriptor = unsafe {
        libc::syscall(
            libc::SYS_openat2,
            directory,
            path.as_ptr(),
            &how,
            std::mem::size_of_val(&how),
        )
    };
    if descriptor < 0 {
        return Err(io::Error::last_os_error().into());
    }
    // The successful syscall returned an owned descriptor.
    Ok(unsafe { File::from_raw_fd(descriptor as i32) })
}

/// Remove one UUID from an already-authorized legacy single-shard store.
/// A missing root is an error, not proof that storage has been purged. Only
/// the committed deletion consumer should call this with its trusted root.
pub(crate) fn unlink_legacy_uuid(
    path: &Path,
    id: Uuid,
    expected: Option<Uuid>,
) -> Result<bool, DiskError> {
    let root = open_root(path)?;
    if let Some(expected) = expected
        && legacy_marker(&root)? != Some(expected)
    {
        return Err(DiskError::Mismatch);
    }
    let id = id.to_string();
    let shard = match open_path(
        root.as_raw_fd(),
        &id.as_bytes()[..2],
        libc::O_RDONLY | libc::O_DIRECTORY,
        BENEATH,
        0,
    ) {
        Ok(shard) => shard,
        Err(DiskError::Io(error)) if error.kind() == io::ErrorKind::NotFound => {
            root.sync_all()?;
            return Ok(false);
        }
        Err(error) => return Err(error),
    };
    let file = match open_file(&shard, id.as_bytes()) {
        Ok(file) => file,
        Err(DiskError::Io(error)) if error.kind() == io::ErrorKind::NotFound => {
            shard.sync_all()?;
            return Ok(false);
        }
        Err(error) => return Err(error),
    };
    unlink_same_entry(&shard, &id, &file.metadata()?)
}

fn unlink_same_entry(
    shard: &File,
    id: &str,
    identity: &std::fs::Metadata,
) -> Result<bool, DiskError> {
    let name = CString::new(id).expect("UUID is ASCII");
    let mut current = std::mem::MaybeUninit::<libc::stat>::uninit();
    // Check the exact basename without following links. unlinkat itself
    // never traverses a final symlink, including after a racing replacement.
    if unsafe {
        libc::fstatat(
            shard.as_raw_fd(),
            name.as_ptr(),
            current.as_mut_ptr(),
            libc::AT_SYMLINK_NOFOLLOW,
        )
    } != 0
    {
        return Err(io::Error::last_os_error().into());
    }
    let current = unsafe { current.assume_init() };
    if current.st_mode & libc::S_IFMT != libc::S_IFREG
        || current.st_ino != identity.ino()
        || current.st_dev != identity.dev()
        || current.st_nlink != 1
        || current.st_size != identity.len() as i64
        || current.st_mtime != identity.mtime()
        || current.st_mtime_nsec != identity.mtime_nsec()
        || current.st_ctime != identity.ctime()
        || current.st_ctime_nsec != identity.ctime_nsec()
    {
        return Err(DiskError::Mismatch);
    }
    if unsafe { libc::unlinkat(shard.as_raw_fd(), name.as_ptr(), 0) } != 0 {
        return Err(io::Error::last_os_error().into());
    }
    shard.sync_all()?;
    Ok(true)
}

/// Remove only generated derivatives for one opaque resource URI. A deployed
/// cache may still contain entries predating the sharded layout.
pub(crate) fn remove_thumbnail(root: &Path, uri: &str) -> Result<(), DiskError> {
    fn remove(dir: &File, name: String) -> Result<(), DiskError> {
        match open_file(dir, name.as_bytes()) {
            Ok(file) => unlink_same_entry(dir, &name, &file.metadata()?).map(|_| ()),
            Err(DiskError::Io(error)) if error.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(error),
        }
    }
    let key = hex::encode(Sha256::digest(uri));
    let dir = open_root(root)?;
    let relative = format!("{}/{}", &key[..2], &key[2..4]);
    match open_path(dir.as_raw_fd(), relative.as_bytes(), libc::O_RDONLY | libc::O_DIRECTORY, BENEATH, 0) {
        Ok(shard) => {
            remove(&shard, format!("{key}.webp"))?;
            remove(&shard, format!("{key}.json"))?;
        }
        Err(DiskError::Io(error)) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error),
    }
    remove(&dir, format!("{key}.png"))?;
    remove(&dir, format!("{key}.json"))
}

#[test]
fn remove_thumbnail_is_confined_to_one_resource_and_skips_missing_derivatives() {
    use std::{fs, os::unix::fs::symlink};
    let root = std::env::temp_dir().join(Uuid::new_v4().to_string());
    let uri = "document://synthetic/attachments/item";
    let key = hex::encode(Sha256::digest(uri));
    let shard = root.join(&key[..2]).join(&key[2..4]);
    fs::create_dir_all(&shard).unwrap();
    let preview = shard.join(format!("{key}.webp"));
    let legacy = root.join(format!("{key}.json"));
    let unrelated = root.join("unrelated");
    fs::write(&preview, "derived").unwrap();
    fs::write(&legacy, "legacy").unwrap();
    fs::write(&unrelated, "keep").unwrap();
    remove_thumbnail(&root, uri).unwrap();
    remove_thumbnail(&root, uri).unwrap();
    assert!(!preview.exists() && !legacy.exists());
    symlink(&unrelated, &preview).unwrap();
    assert!(remove_thumbnail(&root, uri).is_err());
    assert_eq!(fs::read_to_string(unrelated).unwrap(), "keep");
    fs::remove_dir_all(root).unwrap();
}
