//! Observe submitted external provider executions and recover terminal Work waits. Neither
//! path starts executions. A lost observation can be read again after restart.
use crate::app::process::persistence::external_worker as statements;
use std::time::Duration;

use futures_util::{StreamExt, stream};
use sqlx::PgPool;
use uuid::Uuid;

use super::scope;
use crate::{
    app::process::{external_callback as callback, external_refresh as refresh, metrics},
    app::process::capabilities::external as adapter,
    core::{
        http::{ApiError, AppState},
        params,
    },
};

// Native launches can have a Work waiting for their result too. They are
// never candidates for an external poll or a submission.
const NATIVE_WAIT: &str = "r.deleted_at IS NULL AND r.engine_code='galaris'
                         AND r.launch_snapshot->>'access'='delegated'";
const WAIT: &str = "r.status IN ('success','error','cancelled')
                     AND r.await_work_id IS NOT NULL AND r.await_resolved_at IS NULL";

async fn resolve(pool: &PgPool, id: Uuid) -> Result<(), ApiError> {
    let mut tx = pool.begin().await?;
    if sqlx::query_scalar::<_, Uuid>(sqlx::AssertSqlSafe(statements::resolve_select_runs(scope("$2"), &NATIVE_WAIT, &WAIT)))
    .bind(id)
    .bind(crate::app::process::capabilities::external::service_code())
    .fetch_optional(&mut *tx)
    .await?
    .is_some()
    {
        callback::resolve(&mut tx, id).await?;
    }
    tx.commit().await?;
    Ok(())
}

#[derive(sqlx::FromRow)]
struct Batch {
    waits: Vec<Uuid>,
    #[sqlx(json)]
    polls: Vec<(Uuid, String)>,
    delay: Option<f64>,
}

// Project only IDs and revision fences. The idle path obtains both queues
// and their next deadline in a single snapshot, without retaining credentials.
async fn discover(pool: &PgPool, stale: u64) -> Result<Batch, ApiError> {
    Ok(sqlx::query_as(sqlx::AssertSqlSafe(statements::discover_select_statement_timestamp(scope("$2"), &NATIVE_WAIT, &WAIT))).bind(stale as f64).bind(crate::app::process::capabilities::external::service_code())
    .fetch_one(pool).await?)
}

async fn recover(pool: &PgPool, ids: Vec<Uuid>) {
    for id in ids {
        if let Err(error) = resolve(pool, id).await {
            tracing::warn!(run_id=%id,status=%error.status(),"External Process Work recovery failed");
        }
    }
}

async fn poll(state: &AppState, id: Uuid, version: String) -> Result<(), ApiError> {
    let mut tx = state.pool.begin().await?;
    let Some(run) = refresh::load_for_poll(&mut tx, id).await? else {
        return Ok(());
    };
    if run.version != version {
        return Ok(());
    }
    tx.commit().await?;
    let observed = refresh::observe(&run, state).await?;

    let mut tx = state.pool.begin().await?;
    let current = refresh::load_for_poll(&mut tx, id).await?;
    // A concurrent callback, cancellation or credentials change wins.
    if current.as_ref() != Some(&run) {
        return Ok(());
    }
    let failure = match observed {
        Ok(snapshot) => {
            refresh::apply(&mut tx, id, snapshot, "engine.refresh").await?;
            callback::reconcile(&mut tx, state.encryption.as_deref(), id).await?;
            None
        }
        Err((code, retryable)) => {
            refresh::failed(&mut tx, &run, code, retryable).await?;
            Some(code)
        }
    };
    let (status, pending): (String, bool) = sqlx::query_as(sqlx::AssertSqlSafe(statements::poll_select_runs(&WAIT)))
    .bind(id)
    .fetch_one(&mut *tx)
    .await?;
    callback::notify(&mut tx, id, &status).await?;
    tx.commit().await?;
    if let Some(code) = failure {
        metrics::refresh_failure(adapter::service_code(), code);
    }
    // A Work lease must not roll back an already observed terminal result.
    if pending {
        resolve(&state.pool, id).await?;
    }
    Ok(())
}

async fn tick(state: &AppState, stale: u64) -> Result<Option<Duration>, ApiError> {
    let started = tokio::time::Instant::now();
    let Batch { waits, polls, delay } = discover(&state.pool, stale).await?;
    let busy = !waits.is_empty() || !polls.is_empty();
    recover(&state.pool, waits).await;
    stream::iter(polls)
        .for_each_concurrent(4, |(id, version)| async move {
            if let Err(error) = poll(state, id, version).await {
                tracing::warn!(run_id=%id,status=%error.status(),"External Process refresh failed");
            }
        })
        .await;
    let deadline = delay.map(|seconds| {
        Duration::from_secs_f64(seconds.clamp(0.0, 300.0))
            .saturating_sub(started.elapsed())
            .max(Duration::from_secs(1))
    });
    // Work leases and an interrupted observation may still need retry.
    let retry = busy.then(|| Duration::from_secs(stale.clamp(1, 10)));
    Ok(deadline.into_iter().chain(retry).min())
}

async fn cycle(state: &AppState) -> Result<Option<Duration>, ApiError> {
    const STALE: &str = "PROCESS_REFRESH_STALENESS_SECONDS";
    let values = params::stored_values(&state.pool, &[STALE]).await?;
    let setting = |name: &str| {
        params::normalized_runtime_value(name, values.get(name).and_then(Option::as_deref))
    };
    let stale = setting(STALE)
        .and_then(|value| value.parse().ok())
        .ok_or_else(ApiError::internal)?;
    // Each external refresh owns its configured timeout. It must not also
    // cap the entire queue, in particular the settlement of completed waits.
    tick(state, stale).await
}

pub(super) async fn serve(state: &AppState) {
    let mut timer = crate::app::signals::MONITOR.clock(Duration::from_secs(1));
    loop {
        tokio::select! {
            biased;
            _ = state.shutdown.cancelled() => return,
            _ = async {
                timer.tick().await;
                match cycle(state).await {
                    Ok(Some(delay)) => timer.after(delay),
                    Ok(None) => {}
                    Err(error) => {
                        tracing::warn!(status=%error.status(),"External Process monitor failed");
                        timer.retry();
                    }
                }
            } => {}
        }
    }
}

#[cfg(all(test, galaris_server))]
#[path = "../tests/external_worker/monitor/mod.rs"]
pub(in crate::app::process) mod tests;
