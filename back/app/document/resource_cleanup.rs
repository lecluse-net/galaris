//! Drain committed native Document cleanup jobs alongside Python's worker.
//! The lease fences acknowledgments. Storage independently rechecks liveness
//! and holds the relevant locks until the filesystem operation finishes.
use std::time::Duration;

use chrono::{DateTime, Utc};
use sqlx::PgPool;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::{
    app::document::memory_port::{CleanupRoots, protect_document_cleanup, protect_storage_orphan},
    core::storage::{self, PurgeError},
};

#[derive(sqlx::FromRow)]
struct Job {
    id: Uuid,
    pointer: Option<String>,
    locked_at: DateTime<Utc>,
}

async fn process_next(
    pool: &PgPool,
    roots: &CleanupRoots,
    selected: Option<Uuid>,
) -> Result<bool, sqlx::Error> {
    let Some(job) = sqlx::query_as::<_, Job>(
        "WITH candidate AS (
            SELECT id FROM public.document_automation_jobs
            WHERE kind='resource_cleanup' AND payload->>'provider'='native'
              AND ($1::uuid IS NULL OR id=$1)
              AND ((status='pending' AND available_at<=statement_timestamp())
                OR (status='running' AND locked_at<statement_timestamp()-interval '10 minutes'))
            ORDER BY available_at,id LIMIT 1 FOR UPDATE SKIP LOCKED
         )
         UPDATE public.document_automation_jobs j
         SET status='running',locked_at=clock_timestamp(),updated_at=clock_timestamp(),attempts=attempts+1
         FROM candidate c WHERE j.id=c.id
         RETURNING j.id,j.payload->>'pointer' AS pointer,j.locked_at",
    )
    .bind(selected)
    .fetch_optional(pool)
    .await? else { return Ok(false); };

    let pointer = job
        .pointer
        .as_deref()
        .and_then(|raw| Uuid::parse_str(raw).ok().filter(|id| id.to_string() == raw));
    let outcome = match pointer {
        Some(id) => remove(pool, roots, id).await,
        None => Err(PurgeError::InvalidReference),
    };
    let (error, busy) = match outcome {
        Ok(()) => (None, false),
        Err(PurgeError::Database(error)) => {
            let busy = error
                .as_database_error()
                .is_some_and(|db| db.code().as_deref() == Some("55P03"));
            (Some("Document storage database unavailable"), busy)
        }
        Err(PurgeError::InvalidReference) => {
            (Some("Invalid native Document resource identifier"), false)
        }
        Err(PurgeError::Referenced) => (Some("Document resource still has active aliases"), false),
        Err(PurgeError::Disk(crate::core::storage::DiskError::Mismatch)) => {
            (Some("Document storage integrity check failed"), false)
        }
        Err(PurgeError::FailedTask(error)) if error.is_cancelled() => {
            (Some("Document cleanup task cancelled"), false)
        }
        Err(_) => (
            Some("Document storage unavailable or integrity check failed"),
            false,
        ),
    };
    // NOWAIT on a reference table is normal under concurrent edits. Yield
    // without exhausting the five attempts reserved for actual failures.
    sqlx::query(
        "UPDATE public.document_automation_jobs
         SET status=CASE WHEN $3::text IS NULL THEN 'success'
                  WHEN $4 OR attempts<5 THEN 'pending' ELSE 'error' END,
             attempts=attempts-CASE WHEN $4 THEN 1 ELSE 0 END,
             available_at=CASE WHEN $3 IS NULL THEN available_at ELSE clock_timestamp()
                + interval '1 second' * CASE WHEN $4 THEN 2 ELSE LEAST(300,power(2,LEAST(attempts,9))) END END,
             locked_at=NULL,last_error=$3,updated_at=clock_timestamp()
         WHERE id=$1 AND status='running' AND locked_at=$2",
    )
    .bind(job.id).bind(job.locked_at).bind(error).bind(busy)
    .execute(pool).await?;
    if let Some(reason) = error
        && !busy
    {
        tracing::warn!(job=%job.id, reason, "Document resource cleanup failed");
    }
    Ok(true)
}

async fn remove(pool: &PgPool, roots: &CleanupRoots, id: Uuid) -> Result<(), PurgeError> {
    let mut tx = pool.begin().await?;
    // A managed UUID never authorizes an unlink on the legacy volume.
    // Fence concurrent registrations before deciding which store owns it.
    sqlx::query("LOCK TABLE public.files IN SHARE MODE NOWAIT")
        .execute(&mut *tx)
        .await?;
    sqlx::query("SET LOCAL row_security=off")
        .execute(&mut *tx)
        .await?;
    if sqlx::query_scalar::<_, bool>("SELECT EXISTS(SELECT FROM public.files WHERE id=$1)")
        .bind(id)
        .fetch_one(&mut *tx)
        .await?
    {
        tx.commit().await?;
        storage::purge_orphaned_file(pool, &roots.managed, id, protect_document_cleanup).await?;
        return Ok(());
    }
    if protect_storage_orphan(&mut tx, id).await? {
        tx.commit().await?;
        return Ok(());
    }
    let path = roots.legacy.clone();
    let binding = roots.legacy_binding;
    // Keep ownership locks through unlink even if the caller is cancelled.
    let (result, tx) =
        tokio::task::spawn_blocking(move || (storage::unlink_legacy_uuid(&path, id, binding), tx))
            .await
            .map_err(PurgeError::FailedTask)?;
    result?;
    tx.commit().await?;
    Ok(())
}

pub(crate) async fn serve(pool: PgPool, roots: CleanupRoots, shutdown: CancellationToken) {
    let mut timer = crate::app::signals::CLEANUP.clock(Duration::from_secs(2));
    timer.tick().await;
    while !shutdown.is_cancelled() {
        match process_next(&pool, &roots, None).await {
            Ok(true) => continue,
            Ok(false) => timer.deadline(sqlx::query_scalar(
                "SELECT min(CASE WHEN status='pending' THEN available_at
                                 ELSE locked_at + interval '10 minutes' END)
                 FROM public.document_automation_jobs
                 WHERE kind='resource_cleanup' AND payload->>'provider'='native'
                   AND status IN ('pending','running')"
            ).fetch_one(&pool).await),
            Err(_) => {
                timer.retry();
                tracing::warn!("Document cleanup queue unavailable");
            }
        }
        tokio::select! {
            _ = shutdown.cancelled() => return,
            _ = timer.tick() => (),
        }
    }
}

#[cfg(test)]
#[path = "tests/resource_cleanup/mod.rs"]
mod tests;
