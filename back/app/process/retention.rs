//! Preview and hourly retention share the same bounded Process history policy.
//! Each durable consumer must have released its result before the batch limit.

use axum::{
    Json, Router,
    extract::State,
    http::{HeaderMap, StatusCode},
    routing::get,
};
use super::persistence::retention::{Counts, evaluate};
use sqlx::PgConnection;
use std::{collections::BTreeMap, time::Duration};
use tokio_util::sync::CancellationToken;


use crate::core::{
    http::{ApiError, AppState},
    params,
    user::Actor,
};

pub(super) fn routes() -> Router<AppState> {
    Router::new().route("/api/processes/retention/preview", get(preview))
}

const POLICIES: [&str; 4] = [
    "PROCESS_RETENTION_RAW_SNAPSHOT_DAYS",
    "PROCESS_RETENTION_EVENTS_DAYS",
    "PROCESS_RETENTION_OUTPUT_DAYS",
    "PROCESS_RETENTION_RUN_DAYS",
];


async fn preview(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
) -> Result<Json<Counts>, ApiError> {
    let mut tx = state
        .pool
        .begin_with("BEGIN ISOLATION LEVEL REPEATABLE READ, READ ONLY")
        .await?;
    let admin = &["PROCESS_ADMIN"];
    let (global, _) = super::run_access::Grants::require(&mut tx, &actor, &headers, admin)
        .await?
        .management();
    if !global {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "Global Agent management is required",
        ));
    }
    let stored = params::stored_values_in(&mut *tx, &POLICIES).await?;
    let result = batch(&mut tx, policies(&stored)?).await?;
    tx.commit().await?;
    Ok(Json(result))
}

fn policies(stored: &BTreeMap<String, Option<String>>) -> Result<[i32; 4], ApiError> {
    let mut days = [0; 4];
    for (name, value) in POLICIES.into_iter().zip(&mut days) {
        *value =
            params::normalized_runtime_value(name, stored.get(name).and_then(Option::as_deref))
                .and_then(|s| s.parse().ok())
                .ok_or_else(ApiError::internal)?;
    }
    Ok(days)
}

async fn batch(db: &mut PgConnection, days: [i32; 4]) -> Result<Counts, ApiError> {
    evaluate(db, days, false, None).await
}

pub async fn serve(pool: sqlx::PgPool, shutdown: CancellationToken) {
    let mut timer = tokio::time::interval(Duration::from_secs(3600));
    timer.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    loop {
        tokio::select! {
            biased;
            _ = shutdown.cancelled() => return,
            _ = timer.tick() => {}
        }
        tokio::select! {
            biased;
            _ = shutdown.cancelled() => return,
            result = purge(&pool) => match result {
                Ok(counts) if counts != Counts::default() => tracing::info!(?counts,"Process retention completed"),
                Ok(_) => {}
                Err(_) => tracing::warn!("Process retention failed"),
            }
        }
    }
}

async fn purge(pool: &sqlx::PgPool) -> Result<Counts, ApiError> {
    let mut tx = pool.begin().await?;
    let stored = params::lock_stored_values(&mut tx, &POLICIES).await?;
    let counts = evaluate(&mut tx, policies(&stored)?, true, None).await?;
    tx.commit().await?;
    Ok(counts)
}


#[cfg(all(test, galaris_server))]
#[path = "tests/retention/mod.rs"]
mod tests;
