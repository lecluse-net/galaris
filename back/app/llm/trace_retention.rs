//! Compact settled diagnostic payloads without hiding calls or altering receipts.
use std::time::Duration;

use chrono::{DateTime, TimeDelta, Utc};
use sqlx::{PgConnection, PgPool};
use tokio::time::{MissedTickBehavior, interval, timeout};
use tokio_util::sync::CancellationToken;

#[cfg(test)]
mod tests;

pub(crate) async fn serve(pool: PgPool, shutdown: CancellationToken) {
    let mut timer = interval(Duration::from_secs(60));
    timer.set_missed_tick_behavior(MissedTickBehavior::Skip);
    loop {
        tokio::select! {
            biased;
            _ = shutdown.cancelled() => return,
            _ = timer.tick() => {}
        }
        tokio::select! {
            biased;
            _ = shutdown.cancelled() => return,
            result = timeout(Duration::from_secs(30), run(&pool)) => match result {
                Ok(Ok(_)) => {}
                Ok(Err(error)) => tracing::warn!(
                    sqlstate = error.as_database_error().and_then(|e| e.code()).as_deref().unwrap_or("unavailable"),
                    "LLM trace retention failed"
                ),
                Err(_) => tracing::warn!("LLM trace retention timed out"),
            }
        }
        // Keep disk maintenance off the claim loop and out of the SQL trace
        // transaction. Both cleanup passes can resume after interruption.
        tokio::select! {
            biased;
            _ = shutdown.cancelled() => return,
            result = timeout(Duration::from_secs(30), super::store::files::prune_orphans(&pool)) => match result {
                Ok(Ok(_)) => {}
                Ok(Err(error)) => tracing::warn!(%error, "Could not reclaim expired execution files"),
                Err(_) => tracing::warn!("Execution file retention timed out"),
            }
        }
    }
}

pub(super) async fn cutoff(db: &mut PgConnection) -> Result<DateTime<Utc>, sqlx::Error> {
    let days = crate::core::params::stored_value_in(db, "LLM_TRACE_RETENTION_DAYS")
        .await?
        .and_then(|v| v.trim().parse::<i64>().ok())
        .filter(|n| (1..=7).contains(n))
        .unwrap_or(7);
    Ok(Utc::now() - TimeDelta::days(days))
}

async fn run(pool: &PgPool) -> Result<u64, sqlx::Error> {
    let mut tx = pool.begin().await?;
    sqlx::query("SET LOCAL statement_timeout = '30s'")
        .execute(&mut *tx)
        .await?;
    let before = cutoff(&mut tx).await?;
    let archived = prune(&mut tx, before).await?;
    tx.commit().await?;
    Ok(archived)
}

// Background maintenance covers private calls too. No supervision endpoint
// receives their identifiers, and only explicit user actions hide a call.
async fn prune(db: &mut PgConnection, before: DateTime<Utc>) -> Result<u64, sqlx::Error> {
    let result=sqlx::query(concat!(
        "WITH policy AS (SELECT $1::timestamptz AS cutoff, NULL::uuid AS target, NULL::integer AS actor),
         supervisable_calls AS NOT MATERIALIZED (
           SELECT id FROM public.llm_calls
           WHERE deleted_at IS NULL AND completed_at<$1 AND updated_at<$1
             AND status IN ('completed','error','cancelled','failed')
         )\n",
        include_str!("call_retention.sql"),
        include_str!("call_archive.sql"),
    )).bind(before).execute(db).await?;
    Ok(result.rows_affected())
}
