//! Catalogue controls bound to a single authorized agent and transaction.
use super::{Uuid, Value};
use sha2::{Digest, Sha256};
use sqlx::PgConnection;

pub(super) struct Runs<'a> {
    pub(super) db: &'a mut PgConnection,
    pub(super) agent: i32,
}

/// Queue the signal in the same statement as the transition. PostgreSQL
/// publishes it only after the caller commits, alongside the status change.
pub(super) fn wake_notice() -> Result<String, sqlx::Error> {
    crate::core::websocket::encode_notice(crate::app::signals::DREAM_WAKE, None, Value::Null)
}

impl Runs<'_> {
    pub(super) async fn progress(&mut self, size: i64, offset: i64) -> Result<Value, sqlx::Error> {
        sqlx::query_scalar(include_str!("progress.sql"))
            .bind(self.agent)
            .bind(size)
            .bind(offset)
            .fetch_one(&mut *self.db)
            .await
    }

    /// A concurrent or repeated request also acknowledges the terminal
    /// result. Only the transaction that changed the status wakes Dream.
    pub(super) async fn cancel(
        &mut self,
        run: Uuid,
    ) -> Result<bool, sqlx::Error> {
        let row: Option<Uuid> = sqlx::query_scalar(
            "WITH locked AS MATERIALIZED (
                SELECT id,status FROM public.file_index_runs
                WHERE id=$1 AND agent_id=$2 FOR UPDATE
             ), changed AS (
                UPDATE public.file_index_runs r SET status='cancelled',updated_at=clock_timestamp()
                FROM locked l WHERE r.id=l.id AND r.agent_id=$2
                  AND l.status IN ('queued','running','retry')
                RETURNING r.id,pg_catalog.pg_notify($3,$4)
             )
             SELECT l.id
             FROM locked l LEFT JOIN changed c ON c.id=l.id",
        )
        .bind(run)
        .bind(self.agent)
        .bind(crate::core::websocket::CHANNEL)
        .bind(wake_notice()?)
        .fetch_optional(&mut *self.db)
        .await?;
        Ok(row.is_some())
    }

    pub(super) async fn retry_repairs(&mut self) -> Result<u64, sqlx::Error> {
        let count = sqlx::query(
            "UPDATE public.file_observation_repairs
             SET status='pending', attempts=0, next_attempt_at=statement_timestamp(), error_type=NULL
             WHERE agent_id=$1 AND status='error'",
        )
        .bind(self.agent)
        .execute(&mut *self.db)
        .await?
        .rows_affected();
        if count > 0 {
            super::super::observations::wake_repair(self.db).await?;
        }
        Ok(count)
    }
}

/// Admission and workers serialize on the same connection, stamp and runtime.
/// Keep the subsequent read in its own statement to see a previous commit.
pub(super) async fn lock_catalogue(
    db: &mut PgConnection,
    connection: i32,
    stamp: &str,
    runtime: &str,
) -> Result<(), sqlx::Error> {
    let digest = Sha256::digest(format!("file-catalogue:{connection}:{stamp}:{runtime}"));
    let lock = i64::from_be_bytes(digest[..8].try_into().expect("SHA256 prefix"));
    sqlx::query("SELECT pg_advisory_xact_lock($1)")
        .bind(lock)
        .execute(db)
        .await?;
    Ok(())
}
