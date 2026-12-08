use axum::{
    Json, Router,
    extract::{Path, State},
    http::{HeaderMap, StatusCode},
    routing::get,
};
use uuid::Uuid;

use super::{privileges::read_privileges, repeatability};
use crate::core::{
    authorize::require_any,
    http::{ApiError, AppState, localized},
    user::Actor,
};

pub(crate) fn routes() -> Router<AppState> {
    Router::new().route(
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
                ["Unknown Lab mechanism", "Mécanisme de Lab inconnu", "未知实验室机制"],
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
mod tests;
