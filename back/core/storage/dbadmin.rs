//! Required volume binding and optional tombstone reconciliation.

use std::collections::HashSet;
use std::path::Path;

use galaris_database::{Connection, Postgres, Row, Settings, Transaction, query, query_scalar};

use crate::disk;

const PAGE_SIZE: i64 = 500;
pub const DISK_IDENTITY: &str = "core.storage.disk_identity";
pub const PENDING_PURGES: &str = "core.storage.pending_purges";

struct Request<'a> {
    database: &'a Settings,
    root: &'a Path,
    operation: Operation<'a>,
}

#[derive(Clone, Copy)]
enum Operation<'a> {
    Bind,
    PurgePage { after: Option<&'a str> },
}

enum Receipt {
    Bind,
    PurgePage { next: Option<String>, deferred: Vec<Deferred> },
}

pub struct Deferred {
    pub id: String,
    pub reason: String,
}

pub async fn verify_disk(database: &Settings, root: &Path) -> Result<(), String> {
    reconcile(&Request { database, root, operation: Operation::Bind }).await?;
    Ok(())
}

/// Keep one fixed-size page and its diagnostics in memory. Publish its progress
/// only after commit, so interruption remains reversible at each tombstone.
pub async fn resume_pending_purges(
    database: &Settings, root: &Path, mut on_page: impl FnMut(Vec<Deferred>) -> Result<(), String>,
) -> Result<(), String> {
    let mut cursor: Option<String> = None;
    loop {
        let receipt = reconcile(&Request {
            database, root, operation: Operation::PurgePage { after: cursor.as_deref() },
        }).await?;
        let Receipt::PurgePage { next, deferred } = receipt else {
            return Err("invalid managed storage purge receipt".into());
        };
        on_page(deferred)?;
        let Some(next) = next else { return Ok(()) };
        if cursor.as_ref().is_some_and(|prior| next <= *prior) {
            return Err("managed storage purge cursor did not advance".into());
        }
        cursor = Some(next);
    }
}

async fn reconcile(request: &Request<'_>) -> Result<Receipt, String> {
    if !request.root.is_absolute() {
        return Err("managed file root must be absolute".into());
    }
    if let Operation::PurgePage { after: Some(after) } = request.operation
        && !disk::canonical_uuid(after)
    {
        return Err("invalid managed storage purge cursor".into());
    }
    let database = request.database;
    let mut connection = database.connect_for_write("galaris-storage-reconciler").await
        .map_err(|error| format!("connect managed storage reconciler: {error}"))?;
    let mut tx = connection.begin().await.map_err(|error| failure(database, "begin", &error))?;
    let result = reconcile_locked(&mut tx, request).await;
    match result {
        Ok(receipt) => {
            tx.commit().await.map_err(|error| failure(database, "commit", &error))?;
            Ok(receipt)
        }
        Err(cause) => match tx.rollback().await {
            Ok(()) => Err(cause),
            Err(error) => Err(format!("{cause}\n{}", failure(database, "rollback", &error))),
        },
    }
}

async fn reconcile_locked(tx: &mut Transaction<'_, Postgres>, request: &Request<'_>) -> Result<Receipt, String> {
    let database = request.database;
    let bound = lock_disk_identity(tx, database).await?;
    match request.operation {
        Operation::Bind => {
            ensure_locked_disk(tx, database, request.root, bound).await?;
            Ok(Receipt::Bind)
        }
        Operation::PurgePage { after } => {
            let id = bound.ok_or("managed file volume is not bound")?;
            let root = disk::verify_bound_root(request.root, &id)?;
            purge_page(tx, database, &root, after).await
        }
    }
}

/// Bind the mounted store with the registry writes of the caller's action.
pub(super) async fn ensure_disk_in(
    tx: &mut Transaction<'_, Postgres>, database: &Settings, root: &Path,
) -> Result<String, String> {
    let bound = lock_disk_identity(tx, database).await?;
    ensure_locked_disk(tx, database, root, bound).await
}

async fn lock_disk_identity(
    tx: &mut Transaction<'_, Postgres>, database: &Settings,
) -> Result<Option<String>, String> {
    // Same transaction-scoped lock as Python registration, retirement and legacy migration.
    query("SELECT pg_advisory_xact_lock(4729182036851)")
        .execute(&mut **tx).await.map_err(|error| failure(database, "lock managed file volume", &error))?;
    query_scalar::<_, String>("SELECT id::text FROM public.file_stores WHERE code = 'disk'")
        .fetch_optional(&mut **tx).await.map_err(|error| failure(database, "read managed file identity", &error))
}

async fn ensure_locked_disk(
    tx: &mut Transaction<'_, Postgres>, database: &Settings, root: &Path, bound: Option<String>,
) -> Result<String, String> {
    if !root.is_absolute() {
        return Err("managed file root must be absolute".into());
    }
    if let Some(id) = bound {
        disk::verify_bound_root(root, &id)?;
        Ok(id)
    } else {
        bind_volume(tx, database, root).await
    }
}

async fn bind_volume(
    tx: &mut Transaction<'_, Postgres>, database: &Settings, root: &Path,
) -> Result<String, String> {
    let id = if let Some(orphan) = disk::marker_identity(root)? {
        disk::sync_identity(root)?;
        orphan
    } else {
        let id = query_scalar::<_, String>("SELECT gen_random_uuid()::text")
            .fetch_one(&mut **tx).await.map_err(|error| failure(database, "allocate managed file identity", &error))?;
        disk::publish_identity(root, &id)?;
        id
    };
    query("INSERT INTO public.file_stores (id, code) VALUES ($1::text::uuid, 'disk')")
        .bind(&id).execute(&mut **tx).await
        .map_err(|error| failure(database, "bind managed file volume", &error))?;
    Ok(id)
}

async fn purge_page(
    tx: &mut Transaction<'_, Postgres>, database: &Settings, root: &Path, after: Option<&str>,
) -> Result<Receipt, String> {
    let rows = query(
        "SELECT id::text AS identifier, backend, storage_key, size_bytes, sha256
         FROM public.files
         WHERE deleted_at IS NOT NULL AND purged_at IS NULL
           AND ($1::text::uuid IS NULL OR id > $1::text::uuid)
         ORDER BY id LIMIT $2 FOR UPDATE",
    ).bind(after).bind(PAGE_SIZE).fetch_all(&mut **tx).await
        .map_err(|error| failure(database, "lock pending managed file purges", &error))?;
    let decode_error = |error| failure(database, "decode pending managed file purge", &error);
    let ids = rows.iter().map(|row| row.try_get::<String, _>("identifier"))
        .collect::<Result<Vec<_>, _>>().map_err(decode_error)?;
    let next = if ids.len() == PAGE_SIZE as usize { ids.last().cloned() } else { None };
    if ids.is_empty() {
        return Ok(Receipt::PurgePage { next, deferred: Vec::new() });
    }
    // Take a fresh snapshot after locking file rows. Even an alias committed
    // while waiting for a row lock must be observed before touching its bytes.
    let referenced: HashSet<String> = query_scalar(
        "SELECT DISTINCT file_id::text FROM public.file_aliases WHERE file_id = ANY($1::text[]::uuid[])",
    ).bind(&ids).fetch_all(&mut **tx).await
        .map_err(|error| failure(database, "check pending managed file references", &error))?
        .into_iter().collect();
    let mut deferred = Vec::new();
    for (row, id) in rows.into_iter().zip(ids) {
        let backend: &str = row.try_get("backend").map_err(decode_error)?;
        let storage_key: &str = row.try_get("storage_key").map_err(decode_error)?;
        let size: i64 = row.try_get("size_bytes").map_err(decode_error)?;
        let hash: &str = row.try_get("sha256").map_err(decode_error)?;
        let outcome = if referenced.contains(&id) {
            Err("A referenced managed file cannot be purged".into())
        } else if backend != "disk" {
            Err("Unsupported managed file storage backend".into())
        } else {
            disk::purge(root, &id, storage_key, size, hash)
        };
        if let Err(reason) = outcome {
            deferred.push(Deferred { id, reason });
            continue;
        }
        // Deferred bytes still own their derived records. After a successful
        // unlink (or verified absence), commit derivative removal with the
        // tombstone receipt. An interrupted commit is safe to replay.
        query("DELETE FROM public.file_derivatives WHERE file_id = $1::text::uuid")
            .bind(&id).execute(&mut **tx).await
            .map_err(|error| failure(database, "delete retired managed file derivatives", &error))?;
        query("UPDATE public.files SET purged_at = clock_timestamp() WHERE id = $1::text::uuid")
            .bind(id).execute(&mut **tx).await
            .map_err(|error| failure(database, "record managed file purge", &error))?;
    }
    Ok(Receipt::PurgePage { next, deferred })
}

fn failure(database: &Settings, stage: &str, error: &galaris_database::Error) -> String {
    format!("managed storage {stage}: {}", database.diagnostic(error))
}
