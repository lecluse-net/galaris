//! Shared catalogues required before the human Agent editor can save.

use axum::{
    Extension, Json, Router,
    extract::{Path, Query, State, rejection::QueryRejection},
    http::{HeaderMap, StatusCode},
    routing::get,
};
use serde::{Deserialize, Serialize};
use sqlx::{FromRow, PgPool};

use crate::core::{
    authorize,
    http::{ApiError, AppState, localized},
    user::{self, Actor, Manager, team},
};

pub(in crate::app::agent) mod catalogue;
mod titles;

const READ: &[&str] = &["AGENT_ACCESS", "AGENT_EDIT"];
const EDIT: &[&str] = &["AGENT_EDIT"];
const ALL: &[&str] = &["AGENT_MANAGE_ALL"];

pub(crate) type DriverCatalogue = fn(&AppState) -> Vec<DriverInfo>;

/// HTTP compatibility projection. Runtime metadata is provided at composition.
#[derive(Serialize)]
pub(crate) struct DriverInfo {
    pub(crate) name: &'static str,
    pub(crate) label_key: &'static str,
    pub(crate) available: bool,
    pub(crate) manages_runtime: bool,
    pub(crate) transport: &'static str,
    pub(crate) default_for_creation: bool,
    pub(crate) enabled: bool,
    pub(crate) configured: bool,
    pub(crate) ready: bool,
    pub(crate) reason: Option<&'static str>,
    pub(crate) supports_streaming: bool,
    pub(crate) supports_cancellation: bool,
    pub(crate) use_planner: bool,
    pub(crate) execution_efforts: Vec<&'static str>,
    pub(crate) uses_llm_calls: bool,
}

pub(crate) fn routes(drivers: DriverCatalogue) -> Router<AppState> {
    shared_routes()
        .route("/api/agents/drivers", get(list_drivers))
        .layer(Extension(drivers))
}

pub(crate) fn shared_routes() -> Router<AppState> {
    Router::new()
        .route(
            "/api/agents/titles",
            get(list_titles).post(catalogue::create_title),
        )
        .route(
            "/api/agents/titles/{id}",
            get(read_title)
                .put(catalogue::update_title)
                .delete(catalogue::delete_title),
        )
        .route(
            "/api/agents/groups",
            get(list_groups).post(catalogue::create_group),
        )
        .route(
            "/api/agents/groups/{id}",
            get(read_group)
                .put(catalogue::update_group)
                .delete(catalogue::delete_group),
        )
        .route("/api/agents/managers", get(list_managers))
}

#[derive(Clone, Copy, Deserialize)]
#[serde(default)]
struct Page {
    skip: i64,
    limit: i64,
}

impl Default for Page {
    fn default() -> Self {
        Self { skip: 0, limit: 50 }
    }
}

impl Page {
    fn read(
        query: Result<Query<Self>, QueryRejection>,
        headers: &HeaderMap,
    ) -> Result<Self, ApiError> {
        match query {
            Ok(Query(page)) if page.skip >= 0 && page.limit > 0 => Ok(page),
            _ => Err(ApiError::new(
                StatusCode::UNPROCESSABLE_ENTITY,
                localized(
                    headers,
                    [
                        "Invalid agent catalogue query",
                        "Requête du catalogue d’agents invalide",
                        "智能体目录查询无效",
                    ],
                ),
            )),
        }
    }
}

#[derive(Clone, Serialize, FromRow)]
struct Title {
    id: i32,
    label: String,
    gender: String,
    #[sqlx(default)]
    agent_id: Option<i32>,
}

#[derive(Serialize, FromRow)]
struct Group {
    id: i32,
    name: String,
    order: i32,
    #[sqlx(default)]
    agent_id: Option<i32>,
}

impl From<team::Team> for Group {
    fn from(row: team::Team) -> Self {
        Self { id: row.id, name: row.name, order: row.order, agent_id: None }
    }
}

fn denied(headers: &HeaderMap, privileges: &[&str]) -> ApiError {
    let detail = localized(headers, ["Missing privilege", "Privilège manquant", "缺少权限"]);
    ApiError::new(StatusCode::FORBIDDEN, format!("{detail}: {privileges:?}"))
}

async fn require_read(pool: &PgPool, actor: &Actor, headers: &HeaderMap) -> Result<(), ApiError> {
    if !authorize::check_any(pool, actor, READ).await? {
        return Err(denied(headers, READ));
    }
    Ok(())
}

async fn list_titles(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    query: Result<Query<Page>, QueryRejection>,
) -> Result<Json<Vec<Title>>, ApiError> {
    require_read(&state.pool, &actor, &headers).await?;
    let page = Page::read(query, &headers)?;
    Ok(Json(titles::page(&state.pool, page).await?))
}

async fn read_title(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path(id): Path<i32>,
) -> Result<Json<Title>, ApiError> {
    require_read(&state.pool, &actor, &headers).await?;
    let title = titles::get(&state.pool, id)
        .await?
        .ok_or_else(|| catalogue::missing(&headers, false))?;
    Ok(Json(title))
}

async fn list_groups(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    query: Result<Query<Page>, QueryRejection>,
) -> Result<Json<Vec<Group>>, ApiError> {
    require_read(&state.pool, &actor, &headers).await?;
    let page = Page::read(query, &headers)?;
    let groups = team::page(&state.pool, page.skip, page.limit).await?;
    Ok(Json(groups.into_iter().map(Group::from).collect()))
}

async fn read_group(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path(id): Path<i32>,
) -> Result<Json<Group>, ApiError> {
    require_read(&state.pool, &actor, &headers).await?;
    let group = team::get(&state.pool, id)
        .await?
        .ok_or_else(|| catalogue::missing(&headers, true))?;
    Ok(Json(group.into()))
}

async fn list_managers(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
) -> Result<Json<Vec<Manager>>, ApiError> {
    let mut db = state.pool.begin().await?;
    let grants = authorize::lock_granted_codes_in(
        &mut db, actor.user.id, actor.role_id, &["AGENT_EDIT", "AGENT_MANAGE_ALL"],
    ).await?;
    if !grants.contains("AGENT_EDIT") {
        return Err(denied(&headers, EDIT));
    }
    let managers = user::manager_options(
        &mut db, actor.user.id, grants.contains("AGENT_MANAGE_ALL"),
    ).await?;
    db.commit().await?;
    Ok(Json(managers))
}

async fn list_drivers(
    State(state): State<AppState>,
    Extension(drivers): Extension<DriverCatalogue>,
    actor: Actor,
    headers: HeaderMap,
) -> Result<Json<Vec<DriverInfo>>, ApiError> {
    authorize::require_any(&state.pool, &actor, &headers, READ).await?;
    Ok(Json(drivers(&state)))
}

#[cfg(test)]
#[path = "tests/preparation/mod.rs"]
pub(crate) mod tests;
