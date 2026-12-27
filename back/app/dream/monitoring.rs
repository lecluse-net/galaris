//! Scheduler observations are produced by the worker that owns its loop.
//! Rust owns authorization, receipt aggregation and the HTTP representation.
use axum::{Json, extract::State, http::StatusCode};
use serde_json::Value;
use tokio::time::Duration;

use super::receipts::monitoring;
use crate::app::signals;
use crate::core::{
    http::{ApiError, AppState},
    user::Actor,
    websocket,
};

// Use the publisher's existing takeover condition to flag stale status.
// Its last measurements remain available, with their actual timestamp.
const OBSERVATION: &str = "SELECT runtime || jsonb_build_object('published_at',published_at)
    || CASE WHEN published_at < clock_timestamp() - interval '10 seconds'
                 AND runtime->>'worker_running' IS DISTINCT FROM 'false'
            THEN jsonb_build_object('status','unavailable','last_published_status',runtime->>'status')
            ELSE '{}'::jsonb END
    FROM public.dream_monitoring WHERE id=1";

fn unavailable() -> ApiError {
    ApiError::new(
        StatusCode::SERVICE_UNAVAILABLE,
        "Dream scheduler observation unavailable",
    )
}

pub(super) async fn runtime(
    State(state): State<AppState>,
    actor: Actor,
) -> Result<Json<Value>, ApiError> {
    Ok(Json(Projection::Runtime.read(&state, &actor).await?))
}

pub(super) async fn overview(
    State(state): State<AppState>,
    actor: Actor,
) -> Result<Json<Value>, ApiError> {
    Ok(Json(Projection::Overview.read(&state, &actor).await?))
}

enum Projection {
    Runtime,
    Overview,
}

impl Projection {
    async fn read(self, state: &AppState, actor: &Actor) -> Result<Value, ApiError> {
        let mut tx = monitoring(state, actor).await?;
        let value = match self {
            Self::Runtime => sqlx::query_scalar(OBSERVATION)
                .fetch_optional(&mut *tx)
                .await?
                .ok_or_else(unavailable)?,
            Self::Overview => {
                let (payload, requested) = Self::counts(&mut tx, false).await?;
                if let Some(payload) = payload {
                    payload
                } else {
                    tx.commit().await?;
                    wait_for_counts(state, requested).await?;
                    // Read the role and both grants again after the wait.
                    tx = monitoring(state, actor).await?;
                    Self::counts(&mut tx, true)
                        .await?
                        .0
                        .ok_or_else(unavailable)?
                }
            }
        };
        tx.commit().await?;
        Ok(value)
    }

    async fn counts(
        db: &mut sqlx::PgConnection,
        include_previous: bool,
    ) -> Result<(Option<Value>, bool), ApiError> {
        sqlx::query_as(include_str!("overview.sql"))
            .bind(include_previous)
            .fetch_optional(db)
            .await?
            .ok_or_else(unavailable)
    }
}

// Only an authorized reader may request a scan. The flag coalesces readers
// across replicas. Readers joining an existing scan check the row immediately
// in case completion raced the subscription.
async fn wait_for_counts(state: &AppState, requested: bool) -> Result<(), ApiError> {
    let mut ready = signals::DREAM_COUNTS_READY.clock(Duration::from_millis(500));
    if !requested {
        ready.tick().await;
        let mut tx = state.pool.begin().await?;
        let request = sqlx::query(
            "UPDATE public.dream_monitoring SET pending_requested=true
             WHERE id=1 AND NOT pending_requested AND
             (pending IS NULL OR pending_at IS NULL OR pending_at < clock_timestamp() - interval '3 seconds')",
        )
        .execute(&mut *tx)
        .await?;
        if request.rows_affected() == 1 {
            websocket::notify(&mut tx, "dream.counts_requested", None, Value::Null).await?;
            tx.commit().await?;
            if !signals::online() {
                signals::DREAM_COUNTS_REQUESTED.wake();
            }
        } else {
            tx.commit().await?;
            ready.retry();
        }
    }

    // A slow scan may finish while its publisher is still active. If
    // ownership lapses, the last published counts are still useful.
    loop {
        ready.after(Duration::from_secs(2));
        tokio::select! {
            _ = state.shutdown.cancelled() => return Err(unavailable()),
            _ = ready.tick() => {}
        }
        let pending: bool = sqlx::query_scalar(
            "SELECT pending_requested AND runtime->>'worker_running' IS DISTINCT FROM 'false'
                   AND published_at >= clock_timestamp() - interval '10 seconds'
             FROM public.dream_monitoring WHERE id=1",
        )
        .fetch_optional(&state.pool)
        .await?
        .ok_or_else(unavailable)?;
        if !pending {
            return Ok(());
        }
    }
}
