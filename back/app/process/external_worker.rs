//! Poll only the external provider outbox owned by this runtime. Discovery is advisory:
//! dispatch rechecks eligibility and claims a single job in its own transaction.

use crate::app::process::persistence::external_worker as statements;
use std::time::Duration;

use chrono::{DateTime, Utc};
use futures_util::{StreamExt, stream::FuturesUnordered};
use sqlx::PgExecutor;

use super::external_dispatch;
use crate::core::{
    http::{ApiError, AppState},
    params,
};

pub(super) mod monitor;

pub(super) fn scope(parameter: &str) -> String {
    format!("
    r.deleted_at IS NULL AND r.engine_code={parameter}
    AND r.launch_snapshot->>'authorization_permit' IS NULL
    AND (r.launch_snapshot->>'access'='user'
      OR (r.launch_snapshot->>'access'='assignment'
          AND r.idempotency_key=r.launch_snapshot->>'request_key'))")
}

// The lease lasts at least 30 seconds, or twice the configured start timeout.
// Parameter $1 is the engine start timeout, in seconds.
pub(super) const PENDING: &str = "
    j.status='pending' AND j.available_at<=statement_timestamp()
    AND (j.locked_at IS NULL OR
         extract(epoch FROM statement_timestamp()-j.locked_at) > greatest(30.0,2*$1::float8))";

pub(super) const START_TIMEOUT: &str = "PROCESS_START_TIMEOUT_SECONDS";

pub(super) fn timeout(value: Option<String>) -> Result<f64, ApiError> {
    params::normalized_runtime_value(START_TIMEOUT, value.as_deref())
        .and_then(|seconds| seconds.parse().ok())
        .ok_or_else(ApiError::internal)
}

// Discovery and the next lease boundary use the same parameters and snapshot.
// Only IDs leave PostgreSQL. Dispatch locks and reauthorizes each start.
async fn discover(
    db: impl PgExecutor<'_>,
    timeout: f64,
) -> Result<(Vec<i32>, Option<DateTime<Utc>>), sqlx::Error> {
    sqlx::query_as(sqlx::AssertSqlSafe(statements::discover_select_start_jobs(&PENDING, scope("$2"))))
    .bind(timeout)
    .bind(crate::app::process::capabilities::external::service_code())
    .fetch_one(db)
    .await
}

async fn tick(state: &AppState, app_host: &str) -> Result<Option<DateTime<Utc>>, ApiError> {
    let seconds = timeout(params::stored_value(&state.pool, START_TIMEOUT).await?)?;
    let (ids, next) = discover(&state.pool, seconds).await?;
    let mut pending = FuturesUnordered::new();
    for id in ids {
        pending.push(async move {
            if state.shutdown.is_cancelled() {
                return;
            }
            if let Err(error) = external_dispatch::dispatch(state, app_host, id).await {
                tracing::warn!(job_id=id, status=%error.status(), "External Process admission failed");
            }
        });
    }
    while pending.next().await.is_some() {}
    // A due page needs another pass for locked jobs, newly staged backoff
    // and any remaining starts beyond the admission limit.
    Ok(next)
}

pub async fn serve(state: AppState, app_host: String) {
    tokio::join!(start_jobs(&state, &app_host), monitor::serve(&state));
}

async fn start_jobs(state: &AppState, app_host: &str) {
    let mut ticks = crate::app::signals::START.clock(Duration::from_secs(1));
    loop {
        let _permit = tokio::select! {
            biased;
            _ = state.shutdown.cancelled() => return,
            permit = async {
                ticks.tick().await;
                crate::core::health::rollout::admitted().await
            } => permit,
        };
        // Drain already claimed starts so a late webhook receipt is not lost.
        match tick(state, app_host).await {
            Ok(next) => ticks.deadline(Ok(next)),
            Err(error) => {
                ticks.retry();
                tracing::warn!(status=%error.status(), "External Process discovery failed");
            }
        }
    }
}

#[cfg(test)]
#[path = "tests/external_worker/mod.rs"]
mod tests;
