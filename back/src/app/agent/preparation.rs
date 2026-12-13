//! Shared catalogues required before the human Agent editor can save.

use axum::{
    Extension, Json, Router,
    extract::{Path, Query, State, rejection::QueryRejection},
    http::{HeaderMap, StatusCode},
    routing::get,
};
use serde::{Deserialize, Serialize};
use sqlx::{FromRow, PgPool, Postgres, Transaction};

use crate::core::{
    authorize,
    http::{ApiError, AppState, localized},
    user::Actor,
};

pub(in crate::app::agent) mod catalogue;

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
            Ok(Query(page)) if page.skip >= 0 && (1..=500).contains(&page.limit) => Ok(page),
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

#[derive(Serialize, FromRow)]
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

#[derive(Serialize, FromRow)]
struct Manager {
    id: i32,
    email: String,
    display_name: Option<String>,
    is_current_user: bool,
    #[sqlx(default)]
    agent_id: Option<i32>,
}

async fn require<'a>(
    pool: &'a PgPool,
    actor: &Actor,
    headers: &HeaderMap,
    privileges: &[&str],
) -> Result<Transaction<'a, Postgres>, ApiError> {
    let mut db = pool.begin().await?;
    if !authorize::lock_any(&mut db, actor.user.id, actor.role_id, privileges).await? {
        let detail = localized(
            headers,
            ["Missing privilege", "Privilège manquant", "缺少权限"],
        );
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            format!("{detail}: {privileges:?}"),
        ));
    }
    Ok(db)
}

async fn list_titles(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    query: Result<Query<Page>, QueryRejection>,
) -> Result<Json<Vec<Title>>, ApiError> {
    let mut db = require(&state.pool, &actor, &headers, READ).await?;
    let page = Page::read(query, &headers)?;
    let titles = sqlx::query_as(
        "SELECT id,label,gender::text AS gender FROM public.titles ORDER BY id LIMIT $1 OFFSET $2",
    )
    .bind(page.limit)
    .bind(page.skip)
    .fetch_all(&mut *db)
    .await?;
    db.commit().await?;
    Ok(Json(titles))
}

async fn read_title(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path(id): Path<i32>,
) -> Result<Json<Title>, ApiError> {
    let mut db = require(&state.pool, &actor, &headers, READ).await?;
    let title =
        sqlx::query_as("SELECT id,label,gender::text AS gender FROM public.titles WHERE id=$1")
            .bind(id)
            .fetch_optional(&mut *db)
            .await?
            .ok_or_else(|| {
                ApiError::new(
                    StatusCode::NOT_FOUND,
                    localized(
                        &headers,
                        ["Title not found", "Fonction introuvable", "未找到称谓"],
                    ),
                )
            })?;
    db.commit().await?;
    Ok(Json(title))
}

async fn list_groups(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    query: Result<Query<Page>, QueryRejection>,
) -> Result<Json<Vec<Group>>, ApiError> {
    let mut db = require(&state.pool, &actor, &headers, READ).await?;
    let page = Page::read(query, &headers)?;
    let groups = sqlx::query_as(
        r#"SELECT id,name,"order" FROM public.agent_groups WHERE deleted_at IS NULL
           ORDER BY "order",name,id LIMIT $1 OFFSET $2"#,
    )
    .bind(page.limit)
    .bind(page.skip)
    .fetch_all(&mut *db)
    .await?;
    db.commit().await?;
    Ok(Json(groups))
}

async fn read_group(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path(id): Path<i32>,
) -> Result<Json<Group>, ApiError> {
    let mut db = require(&state.pool, &actor, &headers, READ).await?;
    let group = sqlx::query_as(
        r#"SELECT id,name,"order" FROM public.agent_groups
                                     WHERE id=$1 AND deleted_at IS NULL"#,
    )
    .bind(id)
    .fetch_optional(&mut *db)
    .await?
    .ok_or_else(|| {
        ApiError::new(
            StatusCode::NOT_FOUND,
            localized(
                &headers,
                ["Group not found", "Groupe introuvable", "未找到团队"],
            ),
        )
    })?;
    db.commit().await?;
    Ok(Json(group))
}

async fn list_managers(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
) -> Result<Json<Vec<Manager>>, ApiError> {
    let mut db = require(&state.pool, &actor, &headers, EDIT).await?;
    let global = authorize::lock_any(&mut db, actor.user.id, actor.role_id, ALL).await?;
    let managers = sqlx::query_as(
        // The global selector has a bounded public window. The owner selector
        // must never enumerate or disclose other accounts.
        "SELECT id,email,display_name,id=$1 AS is_current_user FROM (
            SELECT id,email,display_name,is_active FROM public.users
            WHERE $2 OR id=$1 ORDER BY id LIMIT 500
         ) candidates WHERE is_active ORDER BY id",
    )
    .bind(actor.user.id)
    .bind(global)
    .fetch_all(&mut *db)
    .await?;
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
mod tests;
