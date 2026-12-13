//! Messenger configuration discovery and remembered decisions during coexistence.
use axum::{
    Json, Router,
    extract::{Query, State, rejection::QueryRejection},
    http::{HeaderMap, StatusCode},
    routing::get,
};
use serde::Deserialize;
use serde_json::Value;

use crate::core::{
    authorize,
    http::{ApiError, AppState, localized, query_flag},
    params,
    user::Actor,
};

mod catalogue;
pub(super) mod decisions;
mod diagnostics;
mod directory;
pub(crate) use catalogue::{bridge_definition, bridge_protocols};
pub(crate) use diagnostics::test_saved_connection;
pub(crate) use directory::{DirectoryUser, active_messenger_route, search_agent_users};
#[cfg(test)]
mod tests;

pub(crate) fn routes() -> Router<AppState> {
    Router::new()
        .merge(decisions::routes())
        .route(
            "/api/messenger/configuration/test",
            axum::routing::post(diagnostics::test),
        )
        .route("/api/messenger/bridges", get(bridges))
        .route("/api/messenger/channels", get(channels))
        .route("/api/messenger/users", get(directory::users))
        .route("/api/messenger/permissions", get(permissions))
}

async fn bridges(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
) -> Result<Json<Vec<catalogue::Bridge>>, ApiError> {
    authorize::require_any(
        &state.pool,
        &actor,
        &headers,
        &["SERVICE_ACCESS", "SERVICE_EDIT"],
    )
    .await?;
    Ok(Json(catalogue::bridges()))
}

async fn channels(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
) -> Result<Json<Vec<&'static str>>, ApiError> {
    authorize::require_any(
        &state.pool,
        &actor,
        &headers,
        &["CONNECTION_ACCESS", "CONNECTION_EDIT"],
    )
    .await?;
    let configured = params::stored_value(&state.pool, "MESSENGER_ENABLED_CHANNELS").await?;
    Ok(Json(catalogue::enabled(configured.as_deref())))
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct Filters {
    agent_id: Option<i32>,
    allowed: Option<String>,
    pending: Option<String>,
    q: String,
    offset: i64,
    limit: Option<i64>,
}

async fn permissions(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    filters: Result<Query<Filters>, QueryRejection>,
) -> Result<Json<Value>, ApiError> {
    let mut db = state
        .pool
        .begin_with("BEGIN ISOLATION LEVEL REPEATABLE READ")
        .await?;
    let privileges = &[
        "PERMISSION_ACCESS",
        "PERMISSION_DECIDE",
        "PERMISSION_REVOKE",
    ];
    if !authorize::check_any_in(&mut *db, &actor, privileges).await? {
        return Err(authorize::missing_privileges(&headers, privileges));
    }
    let invalid = || {
        ApiError::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            localized(
                &headers,
                [
                    "Invalid permission filters.",
                    "Filtres de permissions incorrects.",
                    "权限筛选条件无效。",
                ],
            ),
        )
    };
    let Query(filters) = filters.map_err(|_| invalid())?;
    let limit = filters.limit.unwrap_or(50);
    if filters.agent_id.is_some_and(|id| id <= 0)
        || filters.q.chars().count() > 500
        || filters.q.contains('\0')
        || filters.offset < 0
        || !(1..=500).contains(&limit)
    {
        return Err(invalid());
    }
    let global = authorize::check_any_in(&mut *db, &actor, &["AGENT_MANAGE_ALL"]).await?;
    let page = sqlx::query_scalar(include_str!("router/permissions.sql"))
        .bind(actor.user.id)
        .bind(global)
        .bind(filters.agent_id)
        .bind(filters.q.trim().to_lowercase())
        .bind(query_flag(filters.pending.as_deref())?)
        .bind(query_flag(filters.allowed.as_deref())?)
        .bind(limit)
        .bind(filters.offset)
        .fetch_one(&mut *db)
        .await?;
    db.commit().await?;
    Ok(Json(page))
}
