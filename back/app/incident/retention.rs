use std::time::Duration;

use chrono::{DateTime, Datelike, Days, Utc};
use sqlx::{PgConnection, PgPool};
use tokio::time::{MissedTickBehavior, interval};
use tokio_util::sync::CancellationToken;

use crate::core::params;

const RETENTION_PARAM: &str = "INCIDENT_TRACE_RETENTION_DAYS";
const BATCH_SIZE: i64 = 100;

pub(crate) async fn serve(pool: PgPool, shutdown: CancellationToken) {
    let mut timer = interval(Duration::from_secs(3_600));
    timer.set_missed_tick_behavior(MissedTickBehavior::Delay);
    loop {
        tokio::select! {
            biased;
            _ = shutdown.cancelled() => break,
            _ = timer.tick() => {}
        }
        tokio::select! {
            biased;
            _ = shutdown.cancelled() => break,
            result = run(&pool) => {
                if result.is_err() {
                    tracing::warn!("Incident trace retention did not complete");
                }
            }
        }
    }
}

async fn run(pool: &PgPool) -> Result<(), sqlx::Error> {
    let mut tx = pool.begin().await?;
    // Pin the opt-in policy for this batch of irreversible trace removals.
    let days = params::lock_stored_values(&mut tx, &[RETENTION_PARAM])
        .await?
        .get(RETENTION_PARAM)
        .and_then(|value| value.as_deref()?.parse::<u64>().ok())
        .unwrap_or_default();
    prune(&mut tx, days, BATCH_SIZE, false).await?;
    tx.commit().await
}

const ELIGIBLE: &str = "SELECT t.incident_id FROM public.failure_incident_traces t
    JOIN public.failure_incidents i ON i.id=t.incident_id
    WHERE i.recovered_at<$1 AND t.created_at<$1 AND t.byte_size>0
    ORDER BY t.created_at,t.incident_id LIMIT $2 FOR UPDATE OF t SKIP LOCKED";

async fn prune(
    db: &mut PgConnection,
    days: u64,
    requested_batch: i64,
    preview: bool,
) -> Result<u64, sqlx::Error> {
    let Some(cutoff): Option<DateTime<Utc>> = Utc::now()
        .checked_sub_days(Days::new(days))
        .filter(|cutoff| days > 0 && cutoff.year() >= 1)
    else {
        return Ok(0);
    };
    let limit = requested_batch.max(1);
    if preview {
        let count = format!("WITH batch AS ({ELIGIBLE}) SELECT count(*) FROM batch");
        let count: i64 = sqlx::query_scalar(sqlx::AssertSqlSafe(count.as_str()))
            .bind(cutoff)
            .bind(limit)
            .fetch_one(db)
            .await?;
        return Ok(count as u64);
    }
    let update = format!(
        "WITH batch AS ({ELIGIBLE})
        UPDATE public.failure_incident_traces t SET
           payload='{{\"retention\":\"expired\"}}'::jsonb,
           truncated_fields=CASE WHEN t.truncated_fields ? '$ (retention)' THEN t.truncated_fields
                                 ELSE t.truncated_fields || '[\"$ (retention)\"]'::jsonb END,
           byte_size=0
        FROM batch WHERE t.incident_id=batch.incident_id"
    );
    Ok(sqlx::query(sqlx::AssertSqlSafe(update.as_str()))
        .bind(cutoff)
        .bind(limit)
        .execute(db)
        .await?
        .rows_affected())
}

#[cfg(test)]
#[path = "tests/retention/mod.rs"]
mod tests;
