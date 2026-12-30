//! Shared HTTP controls and standalone background maintenance of the file catalogue.

use axum::{
    Json, Router,
    extract::{Path, Query, State, rejection::QueryRejection},
    http::{HeaderMap, StatusCode},
    routing::{get, post},
};
use serde::Deserialize;
use serde_json::{Value, json};
use uuid::Uuid;

use crate::core::{
    http::{ApiError, AppState, localized},
    user::Actor,
};

mod history;
mod known;
mod projection;
mod repair;
mod runs;
mod start;
use runs::Runs;
mod traversal;
pub(crate) use traversal::FileTraversal;

#[derive(Clone, Debug, sqlx::FromRow)]
struct Scope {
    connection_id: i32,
    agent_id: i32,
    stamp: String,
    runtime: String,
    started_at: chrono::DateTime<chrono::Utc>,
    scheme: String,
}

pub(crate) async fn serve_index_maintenance(
    state: AppState,
    shutdown: tokio_util::sync::CancellationToken,
) {
    use std::time::Duration;
    let repairs = async {
        let mut clock = crate::app::signals::FILE_REPAIR.clock(Duration::from_secs(2));
        loop {
            clock.tick().await;
            match repair::tick(&state, None).await {
                Ok(true) => {
                    crate::app::signals::FILE_CHECK.wake();
                    clock.retry();
                }
                Ok(false) => clock.deadline(sqlx::query_scalar(
                    "SELECT min(next_attempt_at) FROM public.file_observation_repairs WHERE status='pending'"
                ).fetch_one(&state.pool).await),
                _ => {
                    tracing::warn!("File catalogue repair awaits retry");
                    clock.retry();
                }
            }
        }
    };
    let known = async {
        let mut clock = crate::app::signals::FILE_CHECK.clock(Duration::from_secs(2));
        loop {
            clock.tick().await;
            match known::refresh(&state, None).await {
                Ok(false) => clock.after(Duration::from_secs(30)),
                Ok(true) => clock.retry(),
                _ => {
                    tracing::warn!("File catalogue refresh awaits retry");
                    clock.retry();
                }
            }
        }
    };
    let history = async {
        let mut timer = tokio::time::interval(Duration::from_secs(3600));
        timer.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            timer.tick().await;
            if history::tick(&state.pool).await.is_err() {
                tracing::warn!("File catalogue history maintenance awaits retry");
            }
        }
    };
    tokio::select! {
        biased;
        _ = shutdown.cancelled() => {},
        _ = repairs => {},
        _ = known => {},
        _ = history => {},
    }
}

pub(super) fn routes() -> Router<AppState> {
    Router::new()
        .route(
            "/api/file-share/indexing",
            get(progress).post(start::create),
        )
        .route("/api/file-share/indexing/{run_id}/cancel", post(cancel))
        .route("/api/file-share/indexing/repairs/retry", post(retry))
}

#[derive(Deserialize)]
struct Agent {
    agent_id: i32,
}

#[derive(Deserialize)]
struct Page {
    agent_id: i32,
    page: Option<i64>,
    page_size: Option<i64>,
}

fn invalid_query(headers: &HeaderMap) -> ApiError {
    ApiError::new(
        StatusCode::UNPROCESSABLE_ENTITY,
        localized(
            headers,
            [
                "Invalid indexing parameters",
                "Paramètres d’indexation invalides",
                "索引参数无效",
            ],
        ),
    )
}

async fn progress(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    query: Result<Query<Page>, QueryRejection>,
) -> Result<Json<Value>, ApiError> {
    let Query(query) = query.map_err(|_| invalid_query(&headers))?;
    let size = query.page_size.unwrap_or(50);
    let page = query.page.unwrap_or(1);
    if page < 1 || size < 1 {
        return Err(invalid_query(&headers));
    }
    let offset = (page - 1)
        .checked_mul(size)
        .ok_or_else(|| invalid_query(&headers))?;
    let mut db = super::access::for_agent(
        &state,
        &actor,
        &headers,
        query.agent_id,
        &["FILE_INDEX_ACCESS", "FILE_INDEX_RUN"],
    )
    .await?;
    let result = Runs { db: &mut db, agent: query.agent_id }.progress(size, offset).await?;
    db.commit().await?;
    Ok(Json(result))
}

async fn cancel(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path(run): Path<String>,
    query: Result<Query<Agent>, QueryRejection>,
) -> Result<Json<Value>, ApiError> {
    let Query(query) = query.map_err(|_| invalid_query(&headers))?;
    let run = Uuid::parse_str(&run).map_err(|_| {
        ApiError::path_validation("run_id", "uuid_parsing", "Input should be a valid UUID")
    })?;
    let mut db = super::access::for_agent(
        &state,
        &actor,
        &headers,
        query.agent_id,
        &["FILE_INDEX_RUN"],
    )
    .await?;
    let mut runs = Runs { db: &mut db, agent: query.agent_id };
    if !runs.cancel(run).await? {
        return Err(ApiError::new(
            StatusCode::NOT_FOUND,
            localized(
                &headers,
                [
                    "Index run not found",
                    "Indexation introuvable",
                    "找不到索引任务",
                ],
            ),
        ));
    }
    db.commit().await?;
    Ok(Json(json!({"cancelled": true})))
}

async fn retry(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    query: Result<Query<Agent>, QueryRejection>,
) -> Result<Json<Value>, ApiError> {
    let Query(query) = query.map_err(|_| invalid_query(&headers))?;
    let mut db = super::access::for_agent(
        &state,
        &actor,
        &headers,
        query.agent_id,
        &["FILE_INDEX_RUN"],
    )
    .await?;
    let count = Runs { db: &mut db, agent: query.agent_id }.retry_repairs().await?;
    db.commit().await?;
    Ok(Json(json!({"retried": count})))
}

#[cfg(test)]
#[path = "tests/indexing/mod.rs"]
mod tests;
