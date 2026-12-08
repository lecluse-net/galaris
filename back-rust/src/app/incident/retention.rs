use std::time::Duration;

use chrono::{DateTime, Datelike, Days, Utc};
use sqlx::{PgConnection, PgPool};
use tokio::time::{MissedTickBehavior, interval, timeout};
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
        let job = timeout(Duration::from_secs(30), run(&pool));
        tokio::select! {
            biased;
            _ = shutdown.cancelled() => break,
            result = job => {
                if !matches!(result, Ok(Ok(()))) {
                    tracing::warn!("Incident trace retention did not complete");
                }
            }
        }
    }
}

async fn run(pool: &PgPool) -> Result<(), sqlx::Error> {
    if !sqlx::query_scalar::<_, bool>(
        "SELECT to_regclass('public.params') IS NOT NULL
            AND to_regclass('public.failure_incident_traces') IS NOT NULL",
    )
    .fetch_one(pool)
    .await?
    {
        return Ok(());
    }
    let days = params::stored_value(pool, RETENTION_PARAM)
        .await?
        .and_then(|value| value.parse::<u64>().ok())
        .unwrap_or_default();
    let mut tx = pool.begin().await?;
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
    let limit = requested_batch.clamp(1, 500);
    if preview {
        let count = format!("WITH batch AS ({ELIGIBLE}) SELECT count(*) FROM batch");
        let count: i64 = sqlx::query_scalar(&count)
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
    Ok(sqlx::query(&update)
        .bind(cutoff)
        .bind(limit)
        .execute(db)
        .await?
        .rows_affected())
}

#[cfg(test)]
mod tests;
