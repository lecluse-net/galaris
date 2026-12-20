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

use super::{catalogue, diagnostics, directory};
mod decisions;
#[cfg(test)]
mod tests;

pub(crate) fn routes() -> Router<AppState> {
    Router::new()
        .merge(decisions::routes())
        .route(
            "/api/messenger/configuration/test",
            axum::routing::post(test),
        )
        .route("/api/messenger/bridges", get(bridges))
        .route("/api/messenger/channels", get(channels))
        .route("/api/messenger/users", get(users))
        .route("/api/messenger/permissions", get(permissions))
}

#[derive(Deserialize)]
struct Probe {
    provider: Option<String>,
}

async fn test(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    query: Result<Query<Probe>, QueryRejection>,
) -> Result<Json<Value>, ApiError> {
    authorize::require_any(&state.pool, &actor, &headers, diagnostics::ACCESS).await?;
    let invalid = || ApiError::new(StatusCode::UNPROCESSABLE_ENTITY, "Invalid provider");
    let Query(query) = query.map_err(|_| invalid())?;
    if let Some(value) = &query.provider
        && (value.len() > 64
            || !value.starts_with(|c: char| c.is_ascii_lowercase())
            || !value
                .bytes()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'_'))
    {
        return Err(invalid());
    }
    diagnostics::test(&state, &actor, &headers, query.provider.as_deref()).await.map(Json)
}

async fn bridges(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
) -> Result<Json<&'static [catalogue::Bridge]>, ApiError> {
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
    let configured = params::stored_value(&state.pool, catalogue::CHANNELS).await?;
    Ok(Json(catalogue::enabled(configured.as_deref())))
}

#[derive(Deserialize)]
struct Search {
    agent_id: i32,
    #[serde(default)]
    query: String,
}

async fn users(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    search: Result<Query<Search>, QueryRejection>,
) -> Result<Json<Vec<directory::DirectoryUser>>, ApiError> {
    let invalid = || ApiError::new(StatusCode::UNPROCESSABLE_ENTITY, "Invalid directory search");
    let Query(search) = search.map_err(|_| invalid())?;
    if search.agent_id <= 0 || search.query.chars().count() > 500 || search.query.contains('\0') {
        return Err(invalid());
    }
    directory::search_agent_users(
        &state,
        &actor,
        &headers,
        search.agent_id,
        &search.query,
        &["CONNECTION_ACCESS", "CONNECTION_EDIT"],
    )
    .await
    .map(Json)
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
    let mut requested = privileges.to_vec();
    requested.push("AGENT_MANAGE_ALL");
    let grants = authorize::granted_codes_in(&mut *db, &actor, &requested).await?;
    if !privileges.iter().any(|code| grants.contains(*code)) {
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
    let global = grants.contains("AGENT_MANAGE_ALL");
    let search = super::decisions::Search {
        agent: filters.agent_id,
        query: &filters.q,
        pending: query_flag(filters.pending.as_deref())?,
        allowed: query_flag(filters.allowed.as_deref())?,
        limit,
        offset: filters.offset,
    };
    let page = super::decisions::page(&mut db, actor.user.id, global, search).await?;
    db.commit().await?;
    Ok(Json(page))
}
