//! Publish a fresh managed file and its owning domain's SQL changes together.
//!
//! Until reconciliation, a same-directory staging link proves exactly which
//! inode this upload owns. It is not a registry or an addressable file.

use std::{
    ffi::CString,
    fs::File,
    future::Future,
    io::{self, Read, Seek, SeekFrom, Write},
    os::{
        fd::{AsRawFd, FromRawFd},
        unix::fs::MetadataExt,
    },
    path::{Path, PathBuf},
    pin::Pin,
};

use galaris_database::{Error, PgConnection, PgPool, query, query_scalar};
use sha2::{Digest, Sha256};

use crate::{disk::canonical_uuid, managed_read::open_bound, migration_disk};

#[derive(Debug)]
pub enum Fault {
    Database(Error),
    Disk(io::Error),
    Worker(tokio::task::JoinError),
    TooLarge,
    InvalidMetadata,
    InvalidIdentity,
}

impl From<Error> for Fault {
    fn from(error: Error) -> Self {
        Self::Database(error)
    }
}

impl From<io::Error> for Fault {
    fn from(error: io::Error) -> Self {
        Self::Disk(error)
    }
}

/// A prevalidated source owned by the caller, such as a staged multipart file.
/// The full contents are verified again before the final link is installed.
pub struct Prepared {
    source: File,
    fingerprint: migration_disk::Fingerprint,
}

impl Prepared {
    pub async fn read(mut source: File, maximum: u64) -> Result<Self, Fault> {
        tokio::task::spawn_blocking(move || {
            source.seek(SeekFrom::Start(0))?;
            let fingerprint = migration_disk::fingerprint(source.try_clone()?, maximum)?;
            if fingerprint.size > maximum || i64::try_from(fingerprint.size).is_err() {
                return Err(Fault::TooLarge);
            }
            Ok(Self {
                source,
                fingerprint,
            })
        })
        .await
        .map_err(Fault::Worker)?
    }
}

pub struct FileMetadata {
    pub name: String,
    pub media_type: String,
    pub created_by: Option<i32>,
}

#[derive(Clone, Debug)]
pub struct Published {
    pub id: String,
    pub size: u64,
}

pub struct Accepted<T> {
    pub value: T,
    /// Alias in the owning domain's existing namespace.
    pub alias: Option<String>,
}

#[derive(Debug)]
pub struct Receipt<T> {
    pub file: Published,
    pub value: T,
    /// A failed cleanup does not turn a committed upload into a failed upload.
    pub cleanup: Result<Recovery, Fault>,
}

#[derive(Debug)]
pub enum Cause<E> {
    Storage(Fault),
    Rejected(E),
    CommitUnknown(Error),
}

#[derive(Debug)]
pub struct Failure<E> {
    pub cause: Cause<E>,
    /// If allocated, this identifies the operation for reconciliation, never
    /// for retry or reuse. A retry is a different publication with a fresh ID.
    pub id: Option<String>,
    pub rollback: Option<Error>,
    pub cleanup: Option<Result<Recovery, Fault>>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Recovery {
    NoReceipt,
    KeptRegistered,
    RemovedUnregistered,
}

type Acceptance<'a, T, E> = Pin<Box<dyn Future<Output = Result<Accepted<T>, E>> + Send + 'a>>;

/// The consumer authorizes before accepting upload bytes and checks the live
/// write policy in `accept`. Its writes and the Storage registration share the
/// same commit. A dropped client future does not run cleanup ahead of the
/// transaction or the blocking filesystem task already in progress.
pub async fn publish<T: Send + 'static, E: Send + 'static>(
    pool: PgPool,
    filesystem_root: PathBuf,
    source: Prepared,
    metadata: FileMetadata,
    accept: impl for<'a> FnOnce(&'a mut PgConnection, &'a Published) -> Acceptance<'a, T, E>
    + Send
    + 'static,
) -> Result<Receipt<T>, Failure<E>> {
    tokio::spawn(publish_and_commit(
        pool,
        filesystem_root,
        source,
        metadata,
        accept,
    ))
    .await
    .map_err(|error| early(Fault::Worker(error)))?
}

async fn publish_and_commit<T, E>(
    pool: PgPool,
    filesystem_root: PathBuf,
    source: Prepared,
    metadata: FileMetadata,
    accept: impl for<'a> FnOnce(&'a mut PgConnection, &'a Published) -> Acceptance<'a, T, E>,
) -> Result<Receipt<T>, Failure<E>> {
    if metadata.name.is_empty()
        || metadata.name.chars().count() > 512
        || metadata.name.contains(['/', '\\'])
        || matches!(metadata.name.as_str(), "." | "..")
        || metadata.name.chars().any(char::is_control)
        || metadata.media_type.is_empty()
        || metadata.media_type.len() > 255
        || !metadata.media_type.bytes().all(|b| b.is_ascii_graphic())
    {
        return Err(early(Fault::InvalidMetadata));
    }
    let mut tx = pool.begin().await.map_err(|error| early(error.into()))?;
    query("SET TRANSACTION ISOLATION LEVEL READ COMMITTED")
        .execute(&mut *tx)
        .await
        .map_err(|error| early(error.into()))?;
    let volume = lock_volume(&mut tx).await.map_err(early)?;
    let id: String = query_scalar("SELECT gen_random_uuid()::text")
        .fetch_one(&mut *tx)
        .await
        .map_err(|error| early(error.into()))?;
    if !canonical_uuid(&id) {
        return Err(early(Fault::InvalidIdentity));
    }
    let file = Published {
        id,
        size: source.fingerprint.size,
    };
    // Reserve the UUID and storage key in the authoritative registry before
    // touching disk. Even a historical row with no bytes rejects the upload.
    // This row is not visible until the consumer and the final link commit.
    if let Err(error) = register(&mut tx, &file, &metadata, &source.fingerprint.sha256).await {
        return Err(Failure {
            cause: Cause::Storage(error.into()),
            id: Some(file.id),
            rollback: tx.rollback().await.err(),
            cleanup: None,
        });
    }
    let path = filesystem_root.clone();
    let id = file.id.clone();
    let applied = tokio::task::spawn_blocking(move || install(&path, &volume, &id, source)).await;
    let (result, cleanup) = match applied {
        Ok(Ok(())) => (accept_and_link(&mut tx, &file, accept).await, true),
        Ok(Err(failed)) => (Err(Cause::Storage(failed.error.into())), failed.owns_stage),
        // A panicked filesystem worker may have left its receipt. Let explicit
        // reconciliation determine what exists rather than improvising a cleanup.
        Err(error) => (Err(Cause::Storage(Fault::Worker(error))), false),
    };
    match result {
        Ok(accepted) => {
            if let Err(error) = tx.commit().await {
                return Err(Failure {
                    cause: Cause::CommitUnknown(error),
                    id: Some(file.id),
                    rollback: None,
                    cleanup: None,
                });
            }
            let cleanup = recover_locked(&pool, &filesystem_root, &file.id).await;
            Ok(Receipt {
                file,
                value: accepted,
                cleanup,
            })
        }
        Err(cause) => {
            let rollback = tx.rollback().await.err();
            let cleanup = if cleanup && rollback.is_none() {
                Some(recover_locked(&pool, &filesystem_root, &file.id).await)
            } else {
                None
            };
            Err(Failure {
                cause,
                id: Some(file.id),
                rollback,
                cleanup,
            })
        }
    }
}

async fn register(
    db: &mut PgConnection,
    file: &Published,
    metadata: &FileMetadata,
    sha256: &str,
) -> Result<(), Error> {
    query(
        "INSERT INTO public.files
          (id, name, original_name, media_type, size_bytes, sha256, backend, storage_key, created_by)
         VALUES ($1::text::uuid, $2, $2, $3, $4, $5, 'disk', $6, $7)",
    )
    .bind(&file.id)
    .bind(&metadata.name)
    .bind(&metadata.media_type)
    .bind(file.size as i64)
    .bind(sha256)
    .bind(key(&file.id))
    .bind(metadata.created_by)
    .execute(db)
    .await
    .map(|_| ())
}

async fn accept_and_link<T, E>(
    db: &mut PgConnection,
    file: &Published,
    accept: impl for<'a> FnOnce(&'a mut PgConnection, &'a Published) -> Acceptance<'a, T, E>,
) -> Result<T, Cause<E>> {
    let accepted = accept(db, file).await.map_err(Cause::Rejected)?;
    if let Some(alias) = accepted.alias {
        if alias.is_empty() || alias.chars().any(char::is_control) {
            return Err(Cause::Storage(Fault::InvalidMetadata));
        }
        query(
            "INSERT INTO public.file_aliases (id, uri, file_id)
             VALUES (gen_random_uuid(), $1, $2::text::uuid)",
        )
        .bind(alias)
        .bind(&file.id)
        .execute(db)
        .await
        .map_err(|error| Cause::Storage(error.into()))?;
    }
    Ok(accepted.value)
}

/// Reconcile a receipt after interruption. Locking a fresh snapshot settles any
/// earlier unknown commit. A registry row, including a tombstone, always takes
/// precedence. Unregistered final bytes may be removed only if they are the
/// same inode as this upload's durable staging link.
pub async fn recover(pool: &PgPool, filesystem_root: &Path, id: &str) -> Result<Recovery, Fault> {
    if !canonical_uuid(id) {
        return Err(Fault::InvalidIdentity);
    }
    let (pool, root, id) = (pool.clone(), filesystem_root.to_owned(), id.to_owned());
    tokio::spawn(async move { recover_locked(&pool, &root, &id).await })
        .await
        .map_err(Fault::Worker)?
}

async fn recover_locked(
    pool: &PgPool,
    filesystem_root: &Path,
    id: &str,
) -> Result<Recovery, Fault> {
    let mut tx = pool.begin().await?;
    // The following read must see the writer's outcome after waiting on its lock.
    query("SET TRANSACTION ISOLATION LEVEL READ COMMITTED")
        .execute(&mut *tx)
        .await?;
    let volume = lock_volume(&mut tx).await?;
    let registered: bool = query_scalar(
        "SELECT EXISTS (SELECT FROM public.files WHERE id = $1::text::uuid
                        OR (backend = 'disk' AND storage_key = $2))",
    )
    .bind(id)
    .bind(key(id))
    .fetch_one(&mut *tx)
    .await?;
    let path = filesystem_root.to_owned();
    let id = id.to_owned();
    let outcome = tokio::task::spawn_blocking(move || reconcile(&path, &volume, &id, registered))
        .await
        .map_err(Fault::Worker)??;
    tx.commit().await?;
    Ok(outcome)
}

async fn lock_volume(db: &mut PgConnection) -> Result<String, Fault> {
    // Same lock as registration, retirement, reconciliation, and migration.
    query("SELECT pg_advisory_xact_lock(4729182036851)")
        .execute(&mut *db)
        .await?;
    query_scalar("SELECT id::text FROM public.file_stores WHERE code = 'disk'")
        .fetch_one(db)
        .await
        .map_err(Fault::Database)
}

fn early<E>(error: Fault) -> Failure<E> {
    Failure {
        cause: Cause::Storage(error),
        id: None,
        rollback: None,
        cleanup: None,
    }
}

fn key(id: &str) -> String {
    format!("{}/{}/{id}", &id[..2], &id[2..4])
}

fn stage_name(id: &str) -> String {
    format!(".upload-{id}.part")
}

#[derive(Debug)]
struct InstallFailure {
    error: io::Error,
    owns_stage: bool,
}

fn install(root: &Path, volume: &str, id: &str, mut input: Prepared) -> Result<(), InstallFailure> {
    let mut owns_stage = false;
    let result = (|| {
        let root = open_bound(root, volume)?;
        let shards = [&id[..2], &id[2..4]];
        let directory =
            migration_disk::descendant(&root, &shards, true)?.ok_or(io::ErrorKind::NotFound)?;
        let stage = stage_name(id);
        let mut output = create_stage(&directory, &stage)?;
        owns_stage = true;
        input.source.seek(SeekFrom::Start(0))?;
        let mut reader = input.source.take(input.fingerprint.size + 1);
        let mut size = 0;
        let mut digest = Sha256::new();
        let mut buffer = vec![0; 64 * 1024];
        loop {
            let count = reader.read(&mut buffer)?;
            if count == 0 {
                break;
            }
            let chunk = &buffer[..count];
            output.write_all(chunk)?;
            digest.update(chunk);
            size += count as u64;
        }
        if size != input.fingerprint.size
            || format!("{:x}", digest.finalize()) != input.fingerprint.sha256
        {
            return Err(io::Error::other("prepared managed upload source changed"));
        }
        output.sync_all()?;
        // The receipt must be durable before the final link is made.
        migration_disk::sync_ancestors(&root, &shards)?;
        link_fresh(&directory, &stage, id)?;
        directory.sync_all()
    })();
    result.map_err(|error| InstallFailure { error, owns_stage })
}

fn create_stage(directory: &File, stage: &str) -> io::Result<File> {
    let stage = CString::new(stage)?;
    // SAFETY: the live directory descriptor and C name identify only one child.
    let fd = unsafe {
        libc::openat(
            directory.as_raw_fd(),
            stage.as_ptr(),
            libc::O_WRONLY | libc::O_CLOEXEC | libc::O_EXCL | libc::O_CREAT | libc::O_NOFOLLOW,
            0o600,
        )
    };
    if fd < 0 {
        Err(io::Error::last_os_error())
    } else {
        // SAFETY: openat returned a new descriptor now owned by this file.
        Ok(unsafe { File::from_raw_fd(fd) })
    }
}

fn link_fresh(directory: &File, stage: &str, id: &str) -> io::Result<()> {
    let stage = CString::new(stage)?;
    let id = CString::new(id)?;
    let fd = directory.as_raw_fd();
    // SAFETY: the live directory descriptor and both C names remain valid.
    if unsafe { libc::linkat(fd, stage.as_ptr(), fd, id.as_ptr(), 0) } == 0 {
        Ok(())
    } else {
        // EEXIST is an error even if the earlier inode contains identical bytes.
        Err(io::Error::last_os_error())
    }
}

fn reconcile(root: &Path, volume: &str, id: &str, registered: bool) -> io::Result<Recovery> {
    let root = open_bound(root, volume)?;
    let shards = [&id[..2], &id[2..4]];
    let Some(directory) = migration_disk::descendant(&root, &shards, false)? else {
        return Ok(Recovery::NoReceipt);
    };
    let name = stage_name(id);
    let Some(stage) = migration_disk::optional(migration_disk::regular(&directory, &name))? else {
        return Ok(Recovery::NoReceipt);
    };
    if !registered
        && let Some(file) = migration_disk::optional(migration_disk::regular(&directory, id))?
    {
        let (stage, file) = (stage.metadata()?, file.metadata()?);
        if stage.dev() == file.dev() && stage.ino() == file.ino() {
            migration_disk::unlink(&directory, id)?;
            // Never drop the last proof of ownership before the unlink is durable.
            directory.sync_all()?;
        }
    }
    migration_disk::unlink(&directory, &name)?;
    directory.sync_all()?;
    Ok(if registered {
        Recovery::KeptRegistered
    } else {
        Recovery::RemovedUnregistered
    })
}

#[cfg(test)]
#[path = "managed_write_tests.rs"]
mod tests;
