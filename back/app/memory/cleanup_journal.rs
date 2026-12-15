//! Durable Rust-only storage effects after a Memory transaction commits.
use chrono::{DateTime, Utc};
use sqlx::{Executor, PgConnection, Postgres};
use uuid::Uuid;

use crate::core::dbadmin::module_actions::{ModuleReconciler, Operation};

#[cfg(all(test, target_os = "linux"))]
mod tests;

pub(super) const LEGACY: &str = "legacy_memory_forget";
pub(super) const MANAGED: &str = "retired_memory_file_purge";

pub(super) static STORAGE_CLEANUP: ModuleReconciler = ModuleReconciler {
    key: "app.memory.storage_cleanup_journal",
    required: true,
    depends_on: &[],
    apply: reconcile,
};

fn reconcile(db: &mut PgConnection) -> Operation<'_, ()> {
    Box::pin(async move {
        crate::core::dbadmin::ensure_schema(db, "galaris_memory_runtime").await?;
        // This declaration contains only static, single-statement DDL.
        // Execute it in the reconciler's existing transaction.
        for ddl in include_str!("cleanup_journal/schema.sql")
            .split_terminator(';')
            .map(str::trim)
            .filter(|statement| !statement.is_empty())
        {
            sqlx::query(ddl).execute(&mut *db).await?;
        }
        sqlx::query(include_str!("cleanup_journal/recover.sql"))
            .execute(&mut *db)
            .await?;
        Ok(())
    })
}

pub(super) async fn enqueue(
    db: &mut PgConnection,
    kind: &str,
    resources: &[Uuid],
) -> Result<Vec<Uuid>, sqlx::Error> {
    let mut jobs = Vec::new();
    for resource in resources {
        let job = sqlx::query_scalar(
            "INSERT INTO galaris_memory_runtime.storage_cleanup AS previous (id,kind,resource_ref,updated_at)
             VALUES(gen_random_uuid(),$1,$2,clock_timestamp())
             ON CONFLICT(kind,resource_ref) DO UPDATE SET
               status=CASE WHEN previous.outcome='retained' THEN 'pending' ELSE previous.status END,
               outcome=CASE WHEN previous.outcome='retained' THEN NULL ELSE previous.outcome END,
               attempts=CASE WHEN previous.outcome='retained' THEN 0 ELSE previous.attempts END,
               updated_at=clock_timestamp()
             WHERE previous.status IN ('pending','running') OR previous.outcome='retained'
             RETURNING id",
        )
        .bind(kind)
        .bind(resource)
        .fetch_optional(&mut *db)
        .await?;
        if let Some(job) = job {
            jobs.push(job);
        }
    }
    Ok(jobs)
}

#[derive(sqlx::FromRow)]
pub(super) struct Claim {
    pub(super) id: Uuid,
    pub(super) resource_ref: Uuid,
    /// None means an expired final claim was recorded as abandoned.
    pub(super) locked_at: Option<DateTime<Utc>>,
}

pub(super) async fn claim<'c>(
    db: impl Executor<'c, Database = Postgres>,
    kind: &str,
    job: Option<Uuid>,
) -> Result<Option<Claim>, sqlx::Error> {
    let claimed: Option<Claim> = sqlx::query_as(
        "WITH next AS (
             SELECT id FROM galaris_memory_runtime.storage_cleanup WHERE kind=$1
             AND ($2::uuid IS NULL OR id=$2)
             AND ((status='pending' AND available_at<=statement_timestamp()
                   AND ($2::uuid IS NOT NULL OR attempts>0 OR updated_at<=statement_timestamp()-interval '2 seconds'))
              OR (status='running' AND locked_at<=statement_timestamp()-interval '5 minutes'))
             ORDER BY available_at,id LIMIT 1 FOR UPDATE SKIP LOCKED
         )
         UPDATE galaris_memory_runtime.storage_cleanup job SET
             status=CASE WHEN attempts>=8 THEN 'abandoned' ELSE 'running' END,
             locked_at=CASE WHEN attempts<8 THEN clock_timestamp() END,
             outcome=CASE WHEN attempts>=8 THEN 'abandoned' ELSE outcome END,
             last_error=CASE WHEN attempts>=8 THEN 'Cleanup attempt budget exhausted' ELSE last_error END,
             attempts=least(attempts+1,8),updated_at=statement_timestamp()
         FROM next WHERE job.id=next.id RETURNING job.id,job.resource_ref,job.locked_at",
    )
    .bind(kind)
    .bind(job)
    .fetch_optional(db)
    .await?;
    if let Some(claimed) = &claimed {
        if claimed.locked_at.is_none() {
            tracing::warn!(job = %claimed.id, kind, "Memory storage cleanup attempt budget exhausted");
        }
    }
    Ok(claimed)
}

pub(super) async fn acknowledge<'c>(
    db: impl Executor<'c, Database = Postgres>,
    claim: Claim,
    outcome: &str,
    failure: Option<&str>,
) -> Result<(), sqlx::Error> {
    let status: Option<String> = sqlx::query_scalar(
        "UPDATE galaris_memory_runtime.storage_cleanup SET
            status=CASE WHEN $3::varchar <> 'deferred' THEN 'success'
                       WHEN attempts>=8 THEN 'abandoned' ELSE 'pending' END,
            outcome=CASE WHEN $3::varchar='deferred' AND attempts>=8 THEN 'abandoned' ELSE $3 END,
            last_error=$4,locked_at=NULL,
            available_at=CASE WHEN $3::varchar='deferred'
               THEN statement_timestamp()+interval '30 seconds' ELSE available_at END,
            updated_at=statement_timestamp()
         WHERE id=$1 AND locked_at=$2 AND status='running' RETURNING status",
    )
    .bind(claim.id)
    .bind(claim.locked_at)
    .bind(outcome)
    .bind(failure)
    .fetch_optional(db)
    .await?;
    if status.as_deref() == Some("abandoned") {
        tracing::warn!(job = %claim.id, "Memory storage cleanup attempt budget exhausted");
    }
    Ok(())
}
