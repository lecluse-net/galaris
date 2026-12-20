//! Scheduler observations are produced by the worker that owns its loop.
//! Rust owns authorization, receipt aggregation and the HTTP representation.
use axum::{Json, extract::State, http::StatusCode};
use serde_json::Value;
use tokio::time::{Duration, Instant, sleep_until};

use super::receipts::monitoring;
use crate::app::signals;
use crate::core::{
    http::{ApiError, AppState},
    user::Actor,
    websocket,
};

const OBSERVATION: &str = "SELECT runtime FROM public.dream_monitoring
    WHERE id=1 AND published_at >= clock_timestamp() - interval '15 seconds'";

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
                let (payload, requested) = Self::counts(&mut tx, 3).await?;
                if let Some(payload) = payload {
                    payload
                } else {
                    tx.commit().await?;
                    wait_for_counts(state, requested).await?;
                    // Read the role and both grants again after the wait.
                    tx = monitoring(state, actor).await?;
                    Self::counts(&mut tx, 5).await?.0.ok_or_else(unavailable)?
                }
            }
        };
        tx.commit().await?;
        Ok(value)
    }

    async fn counts(
        db: &mut sqlx::PgConnection,
        max_age_seconds: i32,
    ) -> Result<(Option<Value>, bool), ApiError> {
        sqlx::query_as(include_str!("overview.sql"))
            .bind(max_age_seconds)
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

    // Treat notifications as hints. Keep the durable row authoritative,
    // with a bounded fallback when another writer misses a notification.
    let deadline = Instant::now() + Duration::from_secs(24);
    loop {
        ready.after(Duration::from_secs(2));
        tokio::select! {
            _ = state.shutdown.cancelled() => return Err(unavailable()),
            _ = sleep_until(deadline) => return Err(unavailable()),
            _ = ready.tick() => {}
        }
        let pending: bool = sqlx::query_scalar(
            "SELECT pending_requested FROM public.dream_monitoring
             WHERE id=1 AND published_at >= clock_timestamp() - interval '15 seconds'",
        )
        .fetch_optional(&state.pool)
        .await?
        .ok_or_else(unavailable)?;
        if !pending {
            return Ok(());
        }
    }
}
