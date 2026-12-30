//! Transactional reference retirement and physical purge of a committed tombstone.
use std::path::Path;

use futures_util::future::BoxFuture;
use sqlx::{PgConnection, PgPool, Postgres, Transaction};
use uuid::Uuid;

use super::identity::lock_volume;
use super::{DiskError, DiskIdentity, file_key};

#[derive(Debug)]
pub(crate) enum PurgeError {
    Database(sqlx::Error),
    Disk(DiskError),
    InvalidReference,
    Referenced,
    UnsupportedBackend,
    FailedTask(tokio::task::JoinError),
}

impl From<sqlx::Error> for PurgeError {
    fn from(error: sqlx::Error) -> Self {
        Self::Database(error)
    }
}

impl From<DiskError> for PurgeError {
    fn from(error: DiskError) -> Self {
        match error {
            DiskError::Database(error) => Self::Database(error),
            error => Self::Disk(error),
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum PurgeOutcome {
    /// Bytes were physically unlinked and the result committed.
    Removed,
    /// The bound store held no entry, e.g. after interruption after unlink.
    AlreadyAbsent,
    /// An earlier committed invocation finalized the tombstone.
    AlreadyPurged,
    /// Unknown or live file. The registry and disk were left alone.
    NotRetired,
}

/// Composition gives Storage a read-only domain reservation check without a
/// dependency on that domain's journal schema. It runs under `files FOR
/// UPDATE`. A producer must hold a lock on that file until its reservation
/// commits; this serializes orphan detection with intent publication.
pub(crate) type PurgeProtection =
    for<'a> fn(&'a mut PgConnection, Uuid) -> BoxFuture<'a, Result<bool, sqlx::Error>>;

/// Remove a domain's exact alias, after the caller has checked its authority.
pub(crate) async fn retire_file_reference(
    tx: &mut Transaction<'_, Postgres>,
    root: &Path,
    uri: &str,
    deleted_by: Option<i32>,
) -> Result<Vec<Uuid>, PurgeError> {
    retire(tx, root, uri, false, deleted_by).await
}

/// Remove a domain's aliases only below an explicit resource prefix. The
/// returned UUIDs are provisional until the caller commits its transaction.
pub(crate) async fn retire_file_references(
    tx: &mut Transaction<'_, Postgres>,
    root: &Path,
    prefix: &str,
    deleted_by: Option<i32>,
) -> Result<Vec<Uuid>, PurgeError> {
    retire(tx, root, prefix, true, deleted_by).await
}

fn valid_reference(reference: &str, prefix: bool) -> bool {
    reference.ends_with('/') == prefix
        && reference
            .split_once("://")
            .is_some_and(|(scheme, path)| !scheme.is_empty() && !path.trim_matches('/').is_empty())
}

async fn lock_root(tx: &mut Transaction<'_, Postgres>, root: &Path) -> Result<(), PurgeError> {
    lock_volume(tx).await?;
    DiskIdentity::select(tx, root).await?.verify_binding().await?;
    Ok(())
}

/// Retire an authorized set of exact file/URI pairs. Verify all pairs before
/// the first deletion. Never lock an alias ahead of the volume and manifest.
pub(crate) async fn retire_aliases(
    tx: &mut Transaction<'_, Postgres>,
    root: &Path,
    entries: &[(Uuid, String)],
    deleted_by: Option<i32>,
) -> Result<Vec<Uuid>, PurgeError> {
    if entries.is_empty() {
        return Ok(Vec::new());
    }
    if entries.iter().any(|(_, uri)| !valid_reference(uri, false)) {
        return Err(PurgeError::InvalidReference);
    }
    let entries: std::collections::BTreeSet<_> =
        entries.iter().map(|(file, uri)| (*file, uri.as_str())).collect();
    let (files, uris): (Vec<_>, Vec<_>) = entries.into_iter().unzip();
    lock_root(tx, root).await?;
    let ids: Vec<Uuid> = sqlx::query_scalar(
        "SELECT id FROM public.files WHERE id=ANY($1) ORDER BY id FOR UPDATE",
    )
    .bind(&files)
    .fetch_all(&mut **tx)
    .await?;
    let matched: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM (
            SELECT a.id FROM public.file_aliases a
            JOIN unnest($1::uuid[],$2::text[]) AS requested(file_id,uri) USING(file_id,uri)
            WHERE a.file_id=ANY($3) ORDER BY a.id FOR UPDATE OF a
         ) AS locked",
    )
    .bind(&files)
    .bind(&uris)
    .bind(&ids)
    .fetch_one(&mut **tx)
    .await?;
    if matched != files.len() as i64 {
        return Err(PurgeError::InvalidReference);
    }
    retire_locked(tx, &ids, None, &uris, deleted_by).await
}

async fn retire(
    tx: &mut Transaction<'_, Postgres>,
    root: &Path,
    reference: &str,
    prefix: bool,
    deleted_by: Option<i32>,
) -> Result<Vec<Uuid>, PurgeError> {
    if !valid_reference(reference, prefix) {
        return Err(PurgeError::InvalidReference);
    }
    lock_root(tx, root).await?;
    // Lock affected identities before aliases or derivatives. This blocks
    // the FK key-share of other live writers as well as native publication.
    let ids: Vec<Uuid> = sqlx::query_scalar(
        "SELECT f.id FROM public.files f WHERE EXISTS (
           SELECT FROM public.file_aliases a WHERE a.file_id=f.id
             AND (CASE WHEN $2 THEN starts_with(a.uri,$1) ELSE a.uri=$1 END)
         ) ORDER BY f.id FOR UPDATE OF f",
    )
    .bind(reference)
    .bind(prefix)
    .fetch_all(&mut **tx)
    .await?;
    retire_locked(tx, &ids, prefix.then_some(reference), &[reference], deleted_by).await
}

async fn retire_locked(
    tx: &mut Transaction<'_, Postgres>,
    ids: &[Uuid],
    prefix: Option<&str>,
    uris: &[&str],
    deleted_by: Option<i32>,
) -> Result<Vec<Uuid>, PurgeError> {
    let mut retired = Vec::new();
    for batch in ids.chunks(500) {
        // Deleting aliases and derivatives is independent. Check the
        // surviving references in a separate statement after both deletes.
        sqlx::query(
            "WITH discarded AS (
                 DELETE FROM public.file_derivatives WHERE file_id=ANY($3)
             )
             DELETE FROM public.file_aliases WHERE file_id=ANY($3)
               AND (CASE WHEN $1::text IS NULL THEN uri=ANY($2) ELSE starts_with(uri,$1) END)",
        )
        .bind(prefix)
        .bind(uris)
        .bind(batch)
        .execute(&mut **tx)
        .await?;
        retired.extend(
            sqlx::query_scalar::<_, Uuid>(
                "UPDATE public.files f SET deleted_at=now(),deleted_by=$2
             WHERE f.id=ANY($1) AND f.deleted_at IS NULL
             AND NOT EXISTS (SELECT FROM public.file_aliases a WHERE a.file_id=f.id)
             RETURNING f.id",
            )
            .bind(batch)
            .bind(deleted_by)
            .fetch_all(&mut **tx)
            .await?,
        );
    }
    retired.sort_unstable();
    Ok(retired)
}

#[derive(sqlx::FromRow)]
struct RegisteredFile {
    backend: String,
    storage_key: String,
    size_bytes: i64,
    sha256: String,
    retired: bool,
    purged: bool,
}

/// Called after the domain commits retirement. No caller transaction or ACL
/// is inherited. A canceled awaiting task does not release database locks in
/// the middle of physical I/O. If the process dies after unlink, a later pass
/// syncs the directory again and finalizes the still-pending tombstone.
pub(crate) async fn purge_retired_file(
    pool: &PgPool,
    root: &Path,
    id: Uuid,
) -> Result<PurgeOutcome, PurgeError> {
    match run_purge(pool, root, id, None).await? {
        Some(outcome) => Ok(outcome),
        None => unreachable!("an explicit purge does not apply the orphan filter"),
    }
}

/// A pending domain job owns both the effect and its acknowledgement. `None`
/// means it is protected; filesystem I/O and registry writes were not started.
pub(crate) async fn purge_orphaned_file(
    pool: &PgPool,
    root: &Path,
    id: Uuid,
    protect: PurgeProtection,
) -> Result<Option<PurgeOutcome>, PurgeError> {
    run_purge(pool, root, id, Some(protect)).await
}

async fn run_purge(
    pool: &PgPool,
    root: &Path,
    id: Uuid,
    protect: Option<PurgeProtection>,
) -> Result<Option<PurgeOutcome>, PurgeError> {
    let pool = pool.clone();
    let root = root.to_path_buf();
    tokio::spawn(async move {
        let mut tx = pool.begin().await?;
        let outcome = purge(&mut tx, &root, id, protect).await?;
        tx.commit().await?;
        Ok(outcome)
    })
    .await
    .map_err(PurgeError::FailedTask)?
}

#[cfg(test)]
pub(crate) struct OrphanPurgePage {
    pub(crate) next_cursor: Option<Uuid>,
    pub(crate) removed: usize,
    pub(crate) completed_without_bytes: usize,
    pub(crate) protected: usize,
    pub(crate) deferred: usize,
}

/// Read committed pending tombstones in index order. A caller can stop
/// between pages; a failure on one entry cannot starve independent repairs.
#[cfg(test)]
pub(crate) async fn purge_orphaned_page(
    pool: &PgPool,
    root: &Path,
    after: Option<Uuid>,
    protect: PurgeProtection,
) -> Result<OrphanPurgePage, sqlx::Error> {
    const LIMIT: i64 = 100;
    let rows: Vec<Uuid> = sqlx::query_scalar(
        "SELECT id FROM public.files WHERE deleted_at IS NOT NULL AND purged_at IS NULL
         AND ($1::uuid IS NULL OR id > $1) ORDER BY id LIMIT $2",
    )
    .bind(after)
    .bind(LIMIT)
    .fetch_all(pool)
    .await?;
    let mut page = OrphanPurgePage {
        next_cursor: rows
            .last()
            .copied()
            .filter(|_| rows.len() == LIMIT as usize),
        removed: 0,
        completed_without_bytes: 0,
        protected: 0,
        deferred: 0,
    };
    for id in rows {
        match purge_orphaned_file(pool, root, id, protect).await {
            Ok(None) => page.protected += 1,
            Ok(Some(PurgeOutcome::Removed)) => page.removed += 1,
            Ok(Some(PurgeOutcome::AlreadyAbsent)) => page.completed_without_bytes += 1,
            Ok(Some(PurgeOutcome::AlreadyPurged | PurgeOutcome::NotRetired)) => {}
            Err(error) => {
                page.deferred += 1;
                // These reasons contain no user payload, storage key, or paths.
                let reason = match &error {
                    PurgeError::Database(_) => "database",
                    PurgeError::Disk(_) => "volume_or_integrity",
                    PurgeError::Referenced => "active_file_reference",
                    PurgeError::UnsupportedBackend => "unsupported_backend",
                    PurgeError::InvalidReference => "invalid_reference",
                    PurgeError::FailedTask(_) => "worker_interrupted",
                };
                tracing::warn!(file_id = %id, reason, "Managed file cleanup deferred");
            }
        }
    }
    Ok(page)
}

async fn purge(
    tx: &mut Transaction<'_, Postgres>,
    root: &Path,
    id: Uuid,
    protect: Option<PurgeProtection>,
) -> Result<Option<PurgeOutcome>, PurgeError> {
    lock_volume(tx).await?;
    let Some(file) = sqlx::query_as::<_, RegisteredFile>(
        "SELECT backend,storage_key,size_bytes,sha256,deleted_at IS NOT NULL AS retired,
                purged_at IS NOT NULL AS purged FROM public.files WHERE id=$1 FOR UPDATE",
    )
    .bind(id)
    .fetch_optional(&mut **tx)
    .await?
    else {
        return Ok(Some(PurgeOutcome::NotRetired));
    };
    if !file.retired {
        return Ok(Some(PurgeOutcome::NotRetired));
    }
    if file.purged {
        return Ok(Some(PurgeOutcome::AlreadyPurged));
    }
    if let Some(protect) = protect
        && protect(&mut *tx, id).await?
    {
        return Ok(None);
    }
    // Includes durable agent and archive aliases. An anomalous tombstone
    // with an extant alias must not be interpreted as physical authority.
    if sqlx::query_scalar::<_, bool>(
        "SELECT EXISTS(SELECT FROM public.file_aliases WHERE file_id=$1)",
    )
    .bind(id)
    .fetch_one(&mut **tx)
    .await?
    {
        return Err(PurgeError::Referenced);
    }
    if file.backend != "disk" {
        return Err(PurgeError::UnsupportedBackend);
    }
    if file.storage_key != file_key(id) {
        return Err(DiskError::Mismatch.into());
    }
    let size = u64::try_from(file.size_bytes).map_err(|_| DiskError::Mismatch)?;
    let mut digest = [0; 32];
    if file.sha256.bytes().any(|b| matches!(b, b'A'..=b'F'))
        || hex::decode_to_slice(file.sha256, &mut digest).is_err()
    {
        return Err(DiskError::Mismatch.into());
    }
    let removed = DiskIdentity::select(&mut *tx, root)
        .await?
        .unlink_verified(id, size, digest)
        .await?;
    sqlx::query("DELETE FROM public.file_derivatives WHERE file_id=$1")
        .bind(id)
        .execute(&mut **tx)
        .await?;
    sqlx::query("UPDATE public.files SET purged_at=statement_timestamp() WHERE id=$1")
        .bind(id)
        .execute(&mut **tx)
        .await?;
    Ok(Some(if removed {
        PurgeOutcome::Removed
    } else {
        PurgeOutcome::AlreadyAbsent
    }))
}

#[cfg(test)]
#[path = "tests/lifecycle/mod.rs"]
mod tests;
