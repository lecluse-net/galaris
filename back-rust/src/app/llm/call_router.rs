//! Human supervision of currently active physical inference calls.

use axum::{
    Json, Router,
    extract::{Query, State, rejection::QueryRejection},
    http::{HeaderMap, StatusCode},
    routing::get,
};
use chrono::NaiveDate;
use serde::Deserialize;
use uuid::Uuid;

use crate::core::{
    authorize,
    http::{ApiError, AppState, localized},
    user::Actor,
};

use super::call_read::{self, CallRead};

pub(crate) use super::call_read::visible_notice;
pub(crate) const ACCESS: &[&str] = &["LLM_CALL_ACCESS", "LLM_CALL_CONTROL"];

pub(crate) fn routes() -> Router<AppState> {
    Router::new().route("/api/llm-calls/running", get(running))
}

#[derive(Deserialize)]
struct RunningQuery {
    limit: Option<i64>,
    date_from: Option<NaiveDate>,
    date_to: Option<NaiveDate>,
    deep_room_id: Option<Uuid>,
}

async fn running(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    query: Result<Query<RunningQuery>, QueryRejection>,
) -> Result<Json<Vec<CallRead>>, ApiError> {
    // Read grants, agent ownership and call state from the same DB snapshot.
    let mut tx = state
        .pool
        .begin_with("BEGIN ISOLATION LEVEL REPEATABLE READ READ ONLY")
        .await?;
    if !authorize::check_any_in(&mut *tx, &actor, ACCESS).await? {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            localized(
                &headers,
                [
                    "Missing privilege: ['LLM_CALL_ACCESS', 'LLM_CALL_CONTROL']",
                    "Privilège manquant : ['LLM_CALL_ACCESS', 'LLM_CALL_CONTROL']",
                    "缺少权限：['LLM_CALL_ACCESS', 'LLM_CALL_CONTROL']",
                ],
            ),
        ));
    }
    let Query(query) = query.map_err(|_| invalid_filters(&headers))?;
    let limit = query.limit.unwrap_or(10);
    if !(1..=50).contains(&limit) {
        return Err(invalid_filters(&headers));
    }
    let global = authorize::check_any_in(&mut *tx, &actor, &["AGENT_MANAGE_ALL"]).await?;
    let calls = call_read::running(
        &mut tx,
        (!global).then_some(actor.user.id),
        query.date_from,
        query.date_to,
        query.deep_room_id,
        limit,
    )
    .await?;
    tx.commit().await?;
    Ok(Json(calls))
}

fn invalid_filters(headers: &HeaderMap) -> ApiError {
    ApiError::new(
        StatusCode::UNPROCESSABLE_ENTITY,
        localized(
            headers,
            [
                "Invalid active-call filters.",
                "Filtres d’appels en cours invalides.",
                "正在运行的调用筛选条件无效。",
            ],
        ),
    )
}

#[cfg(test)]
mod tests;
