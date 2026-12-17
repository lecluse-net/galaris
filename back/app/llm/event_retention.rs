//! Expire only the short replay buffer. Trace archival and durable inference
//! results have independent lifetimes, including on soft-deleted calls.
use chrono::{DateTime, TimeDelta, Utc};
use sqlx::{PgConnection, PgPool};
use std::time::Duration;
use tokio::time::{MissedTickBehavior, interval, timeout};
use tokio_util::sync::CancellationToken;

#[cfg(test)]
mod tests;

pub(crate) async fn serve(pool: PgPool, shutdown: CancellationToken) {
    let mut timer = interval(Duration::from_secs(10));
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
                    "LLM call event retention failed"
                ),
                Err(_) => tracing::warn!("LLM call event retention timed out"),
            }
        }
    }
}

async fn run(pool: &PgPool) -> Result<u64, sqlx::Error> {
    let mut tx = pool.begin().await?;
    // Dropping a Tokio future alone does not interrupt an executing SQL command.
    sqlx::query("SET LOCAL statement_timeout = '30s'")
        .execute(&mut *tx)
        .await?;
    let removed = prune(&mut tx, Utc::now()).await?;
    tx.commit().await?;
    Ok(removed)
}

async fn prune(db: &mut PgConnection, now: DateTime<Utc>) -> Result<u64, sqlx::Error> {
    // All CTEs see the same pre-delete snapshot. Preserve first output even
    // when it is on a different page from the events removed by this tick.
    let result = sqlx::query(concat!(
        "WITH candidates AS MATERIALIZED (
           SELECT c.id,c.started_at,c.first_output_at,c.purpose
           FROM public.llm_calls c
           WHERE EXISTS (SELECT FROM public.llm_call_events WHERE created_at<$1)
             -- For file-backed executions the only events are durable,
             -- bounded admission and result references used by replay.
             AND NOT EXISTS (
                 SELECT FROM public.llm_call_events r WHERE r.call_id=c.id AND r.sequence=1
                   AND (((r.inference_id IS NOT NULL OR r.payload->'request' ? 'gateway_attempt')
                         AND r.payload->'request' ? 'run_file')
                     OR (r.inference_id IS NULL AND r.payload->'request' ? 'media_trace'
                         AND c.deleted_at IS NULL AND c.usage->>'trace_retention' IS DISTINCT FROM 'expired'))
             )
             AND (c.status IN ('completed','error','cancelled')
                  OR (c.status='failed' AND c.usage->>'trace_retention'='expired'
                      AND c.purpose IN ('image.generation','audio.transcription')
                      AND EXISTS (SELECT FROM public.llm_call_events r
                          WHERE r.call_id=c.id AND r.sequence=1 AND r.payload->'request' ? 'media_trace')))
             AND c.completed_at<$1
             AND (c.inference_attempt_id IS NULL OR EXISTS (
                 SELECT FROM public.llm_inference_attempts a WHERE a.id=c.inference_attempt_id
                   AND a.status IN ('completed','failed','stopped','paused','interrupted')
                   AND a.completed_at<$1 AND a.final_sequence IS NOT NULL AND a.result IS NOT NULL
             ))
             AND EXISTS (SELECT FROM public.llm_call_events e WHERE e.call_id=c.id AND e.created_at<$1)
           ORDER BY c.completed_at,c.id LIMIT 100 FOR UPDATE OF c SKIP LOCKED
         ), observed AS MATERIALIZED (
           SELECT c.id, ", include_str!("first_output.sql"), " AS first_output_at
           FROM candidates c WHERE c.first_output_at IS NULL
         ), retained AS (
           UPDATE public.llm_calls c SET first_output_at=o.first_output_at
           FROM observed o WHERE c.id=o.id AND o.first_output_at IS NOT NULL
             AND c.first_output_at IS NULL
         ), expired AS (
           SELECT e.id FROM public.llm_call_events e JOIN candidates c ON e.call_id=c.id
           WHERE e.created_at<$1 ORDER BY e.created_at,e.id LIMIT 5000
         )
         DELETE FROM public.llm_call_events e USING expired WHERE e.id=expired.id"
    )).bind(now - TimeDelta::minutes(10)).execute(db).await?;
    Ok(result.rows_affected())
}
