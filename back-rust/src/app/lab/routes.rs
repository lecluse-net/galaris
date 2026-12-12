use axum::{
    Json, Router,
    extract::{Path, State},
    http::{HeaderMap, StatusCode},
    routing::{get, post},
};
use uuid::Uuid;

use super::{privileges::read_privileges, repeatability};
use crate::core::{
    authorize::require_any,
    http::{ApiError, AppState, localized},
    user::Actor,
};

/// Only coexistence has a worker for Process campaigns.
pub(crate) fn coexist_routes() -> Router<AppState> {
    with_campaign_worker(shared_routes(true))
}

fn with_campaign_worker(app: Router<AppState>) -> Router<AppState> {
    app.route(
        "/api/evaluation/process-campaigns/{identity}/cancel",
        post(super::process_campaign::cancel),
    )
}

pub(crate) fn routes(scheduler_active: bool) -> Router<AppState> {
    shared_routes(scheduler_active)
        .merge(super::from_execution::routes())
        .route(
            "/api/evaluation/process-campaigns/datasets",
            post(super::process_campaign::create_dataset),
        )
        .route(
            "/api/evaluation/process-campaigns/tests",
            post(super::process_campaign::link_test),
        )
}

fn shared_routes(scheduler_active: bool) -> Router<AppState> {
    let app = if scheduler_active {
        super::datasets::runs::scheduler_routes()
    } else {
        Router::new()
    };
    app
        .merge(super::from_message::routes())
        .merge(super::from_source::routes())
        .route("/api/evaluation/config", get(config))
        .route(
            "/api/evaluation/process-campaigns/tests",
            get(super::process_campaign::editor_tests),
        )
        .route(
            "/api/evaluation/process-campaigns/{identity}",
            get(super::process_campaign::read),
        )
        .route(
            "/api/evaluation/process-campaigns/datasets/{identity}",
            get(super::process_campaign::dataset),
        )
        .merge(super::work::routes())
        .merge(super::sources::routes())
        .merge(super::datasets::routes())
        .route(
            "/api/evaluation/{mechanism}/runs/{run_id}/judge-repeatability",
            get(judge_repeatability),
        )
}

async fn judge_repeatability(
    State(state): State<AppState>,
    actor: Actor,
    Path((mechanism, run_id)): Path<(String, String)>,
    headers: HeaderMap,
) -> Result<Json<repeatability::Report>, ApiError> {
    let codes = read_privileges(&mechanism).ok_or_else(|| {
        ApiError::new(
            StatusCode::FORBIDDEN,
            localized(
                &headers,
                [
                    "Unknown Lab mechanism",
                    "Mécanisme de Lab inconnu",
                    "未知实验室机制",
                ],
            ),
        )
    })?;
    require_any(&state.pool, &actor, &headers, &codes).await?;
    let run_id = run_id.parse::<Uuid>().map_err(|_| {
        ApiError::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            localized(
                &headers,
                [
                    "Invalid Lab run identifier",
                    "Identifiant de benchmark invalide",
                    "无效的实验室运行标识",
                ],
            ),
        )
    })?;
    repeatability::read(&state.pool, &mechanism, run_id)
        .await?
        .map(Json)
        .ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, "Lab run not found."))
}

#[cfg(test)]
pub(super) mod tests;

async fn config(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
) -> Result<Json<serde_json::Value>, ApiError> {
    require_any(
        &state.pool,
        &actor,
        &headers,
        super::privileges::DEFINITIONS,
    )
    .await?;
    let mut db = state.pool.acquire().await?;
    let profile = crate::app::llm::profile_selection::current_profile_id(&mut db).await?;
    Ok(Json(
        sqlx::query_scalar(include_str!("config.sql"))
            .bind(profile)
            .fetch_one(&mut *db)
            .await?,
    ))
}
