//! Work management reads and access checks.
use super::native_read::{self, Filters, Listing, Scope};
use crate::core::{
    http::{ApiError, AppState, localized},
    user::Actor,
};
use axum::{
    Json, Router,
    extract::{Path, Query, State, rejection::QueryRejection},
    http::{HeaderMap, StatusCode},
    routing::get,
};
use serde::Deserialize;
use serde_json::Value;
use sqlx::{Postgres, Transaction};
use uuid::Uuid;

pub(crate) const EDIT: &str = "WORK_EDIT";
pub(crate) const ACCESS: &str = "WORK_ACCESS";

pub(crate) fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/work", get(list))
        .route("/api/work/recent", get(recent))
        .route("/api/work/active", get(active))
        .route("/api/work/active-agents", get(active_agents))
        .route("/api/work/{work_id}/children", get(children))
}

#[derive(Deserialize)]
struct ListQuery {
    skip: Option<i64>,
    limit: Option<i64>,
    agent_id: Option<i32>,
    goal_id: Option<Uuid>,
}

#[derive(Deserialize)]
struct ActiveQuery {
    limit: Option<i64>,
}

fn invalid_query(headers: &HeaderMap) -> ApiError {
    ApiError::new(
        StatusCode::UNPROCESSABLE_ENTITY,
        localized(
            headers,
            [
                "Invalid work query.",
                "Paramètres de consultation des travaux invalides.",
                "工作事项查询参数无效。",
            ],
        ),
    )
}

async fn list(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    query: Result<Query<ListQuery>, QueryRejection>,
) -> Result<Json<Value>, ApiError> {
    let Query(page) = query.map_err(|_| invalid_query(&headers))?;
    let filters = Filters {
        skip: page.skip.unwrap_or_default(),
        limit: page.limit.unwrap_or(50),
        agent_id: page.agent_id,
        goal_id: page.goal_id,
        ..Default::default()
    };
    work_list(&state, &actor, &headers, &filters, Listing::All).await
}

async fn recent(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    query: Result<Query<Filters>, QueryRejection>,
) -> Result<Json<Value>, ApiError> {
    let Query(filters) = query.map_err(|_| invalid_query(&headers))?;
    work_list(&state, &actor, &headers, &filters, Listing::Recent).await
}

async fn active(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    query: Result<Query<ActiveQuery>, QueryRejection>,
) -> Result<Json<Value>, ApiError> {
    let Query(page) = query.map_err(|_| invalid_query(&headers))?;
    let filters = Filters {
        limit: page.limit.unwrap_or(10),
        ..Default::default()
    };
    work_list(&state, &actor, &headers, &filters, Listing::Active).await
}

async fn work_list(
    state: &AppState,
    actor: &Actor,
    headers: &HeaderMap,
    filters: &Filters,
    listing: Listing,
) -> Result<Json<Value>, ApiError> {
    let mut transaction = state.pool.begin().await?;
    let scope = lock_scope(&mut transaction, actor, &[ACCESS, EDIT], headers).await?;
    if !filters.valid() {
        return Err(ApiError::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            localized(
                headers,
                [
                    "Invalid work pagination.",
                    "Pagination des travaux invalide.",
                    "工作事项分页无效。",
                ],
            ),
        ));
    }
    let work = native_read::list(&mut transaction, scope, filters, listing).await?;
    transaction.commit().await?;
    Ok(Json(work))
}

async fn active_agents(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
) -> Result<Json<Vec<i32>>, ApiError> {
    let mut transaction = state.pool.begin().await?;
    let scope = lock_scope(&mut transaction, &actor, &[ACCESS, EDIT], &headers).await?;
    let ids = native_read::active_agents(&mut transaction, scope).await?;
    transaction.commit().await?;
    Ok(Json(ids))
}

#[derive(Deserialize)]
struct ChildrenQuery {
    #[serde(default, deserialize_with = "native_read::query_bool")]
    summary: bool,
}

async fn children(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path(work): Path<Uuid>,
    query: Result<Query<ChildrenQuery>, QueryRejection>,
) -> Result<Json<Vec<Value>>, ApiError> {
    let Query(query) = query.map_err(|_| invalid_query(&headers))?;
    let mut transaction = state.pool.begin().await?;
    let scope = lock_scope(&mut transaction, &actor, &[ACCESS, EDIT], &headers).await?;
    let children = native_read::children(&mut transaction, scope, work, query.summary)
        .await?
        .ok_or_else(|| not_found(&headers))?;
    transaction.commit().await?;
    Ok(Json(children))
}

pub(crate) async fn lock_scope(
    transaction: &mut Transaction<'_, Postgres>,
    actor: &Actor,
    privileges: &[&str],
    headers: &HeaderMap,
) -> Result<Scope, ApiError> {
    Scope::lock(transaction, actor.user.id, actor.role_id, privileges)
        .await?
        .ok_or_else(|| forbidden(headers))
}

pub(crate) fn forbidden(headers: &HeaderMap) -> ApiError {
    ApiError::new(
        StatusCode::FORBIDDEN,
        localized(
            headers,
            [
                "Work access denied.",
                "Accès au travail refusé.",
                "无权访问工作事项。",
            ],
        ),
    )
}

pub(crate) fn not_found(headers: &HeaderMap) -> ApiError {
    ApiError::new(
        StatusCode::NOT_FOUND,
        localized(
            headers,
            [
                "Work not found.",
                "Travail introuvable.",
                "未找到工作事项。",
            ],
        ),
    )
}
