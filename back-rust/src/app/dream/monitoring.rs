//! Scheduler observations are produced by the worker that owns its loop.
//! Rust owns authorization, receipt aggregation and the HTTP representation.
use axum::{Json, extract::State, http::StatusCode};
use serde_json::Value;
use tokio::time::{Duration, Instant, sleep};

use super::receipts::monitoring;
use crate::core::{
    http::{ApiError, AppState},
    user::Actor,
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
    let mut tx = monitoring(&state, &actor).await?;
    let snapshot = sqlx::query_scalar(OBSERVATION)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or_else(unavailable)?;
    tx.commit().await?;
    Ok(Json(snapshot))
}

pub(super) async fn overview(
    State(state): State<AppState>,
    actor: Actor,
) -> Result<Json<Value>, ApiError> {
    let mut tx = monitoring(&state, &actor).await?;
    let ready: Option<bool>=sqlx::query_scalar("SELECT coalesce(pending_at >= clock_timestamp() - interval '3 seconds',false)
        FROM public.dream_monitoring WHERE id=1 AND published_at >= clock_timestamp() - interval '15 seconds'")
        .fetch_optional(&mut *tx).await?;
    if !ready.ok_or_else(unavailable)? {
        tx.commit().await?;
        // Never hold a connection during a mechanism scan. The conditional flag
        // folds concurrent readers into one request, including across replicas.
        sqlx::query(
            "UPDATE public.dream_monitoring SET pending_requested=true
             WHERE id=1 AND NOT pending_requested AND
             (pending_at IS NULL OR pending_at < clock_timestamp() - interval '3 seconds')",
        )
        .execute(&state.pool)
        .await?;
        let deadline = Instant::now() + Duration::from_secs(24);
        let mut pause = Duration::from_millis(100);
        loop {
            sleep(pause).await;
            let requested: Option<bool> = sqlx::query_scalar(
                "SELECT pending_requested FROM public.dream_monitoring
                WHERE id=1 AND published_at >= clock_timestamp() - interval '15 seconds'",
            )
            .fetch_optional(&state.pool)
            .await?;
            if !requested.ok_or_else(unavailable)? {
                break;
            }
            if Instant::now() >= deadline {
                return Err(unavailable());
            }
            pause = (pause * 2).min(Duration::from_millis(500));
        }
        // Re-evaluate the live role and both grants after the asynchronous wait.
        tx = monitoring(&state, &actor).await?;
    }
    let payload: Value = sqlx::query_scalar(include_str!("overview.sql"))
        .fetch_optional(&mut *tx)
        .await?
        .ok_or_else(unavailable)?;
    tx.commit().await?;
    Ok(Json(payload))
}
