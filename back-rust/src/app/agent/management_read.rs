//! Human Agent reads. Dialogue grants expose presentation data, not management settings.

use axum::{
    Json, Router,
    extract::{Path, Query, State, rejection::QueryRejection},
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Response},
    routing::get,
};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sqlx::{FromRow, PgConnection, PgPool, Postgres, Transaction, types::Json as SqlJson};

use super::dialogue::{human_dialogue_scope, lock_human_dialogue_for_role};
use crate::core::{
    authorize,
    http::{ApiError, AppState, localized},
    user::Actor,
};

const READ: &[&str] = &["AGENT_ACCESS", "AGENT_EDIT"];
const MANAGE_ALL: &[&str] = &["AGENT_MANAGE_ALL"];
const TEAM_ACCESS: &[&str] = &["TEAM_ACCESS"];

pub(crate) fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/agents", get(list))
        .route("/api/agents/selection", get(selection))
        .route("/api/agents/{id}", get(detail))
        .route("/api/agents/{id}/avatar", get(avatar))
}

#[derive(Deserialize)]
#[serde(default)]
struct AgentPage {
    skip: i64,
    limit: i64,
    agent_driver: Option<String>,
}

impl Default for AgentPage {
    fn default() -> Self {
        Self { skip: 0, limit: 50, agent_driver: None }
    }
}

#[derive(Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Scope {
    #[default]
    Catalogue,
    Management,
    Dialogue,
    Teams,
}

#[derive(Deserialize)]
struct SelectionQuery {
    #[serde(default)]
    scope: Scope,
}

#[derive(Deserialize, Serialize)]
struct Team {
    id: i32,
    name: String,
    order: i32,
}

#[derive(FromRow, Serialize)]
struct AgentOption {
    id: i32,
    agent_id: i32,
    label: String,
    has_avatar: bool,
    #[serde(serialize_with = "crate::core::http::optional_timestamp")]
    updated_at: Option<DateTime<Utc>>,
    driver: Option<String>,
    teams: SqlJson<Vec<Team>>,
}

async fn snapshot(pool: &PgPool) -> Result<Transaction<'_, Postgres>, sqlx::Error> {
    let mut db = pool.begin().await?;
    sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ")
        .execute(&mut *db)
        .await?;
    Ok(db)
}

async fn management_is_global(
    db: &mut Transaction<'_, Postgres>, actor: &Actor,
) -> Result<bool, sqlx::Error> {
    authorize::lock_any(db, actor.user.id, actor.role_id, MANAGE_ALL).await
}

async fn require_read(
    db: &mut Transaction<'_, Postgres>, actor: &Actor, headers: &HeaderMap,
) -> Result<(), ApiError> {
    if authorize::lock_any(db, actor.user.id, actor.role_id, READ).await? {
        return Ok(());
    }
    Err(ApiError::new(StatusCode::FORBIDDEN, localized(headers, [
        "Agent access required", "Accès aux agents requis", "需要访问智能体的权限",
    ])))
}

fn invalid_query(headers: &HeaderMap) -> ApiError {
    ApiError::new(StatusCode::UNPROCESSABLE_ENTITY, localized(headers, [
        "Invalid agent query", "Requête d’agents invalide", "智能体查询无效",
    ]))
}

fn missing_agent(headers: &HeaderMap) -> ApiError {
    ApiError::new(StatusCode::NOT_FOUND, localized(headers, [
        "Agent not found", "Agent introuvable", "未找到智能体",
    ]))
}

async fn list(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    query: Result<Query<AgentPage>, QueryRejection>,
) -> Result<Json<Vec<Value>>, ApiError> {
    let mut db = snapshot(&state.pool).await?;
    require_read(&mut db, &actor, &headers).await?;
    let Query(page) = query.map_err(|_| invalid_query(&headers))?;
    if page.skip < 0 || !(1..=500).contains(&page.limit) {
        return Err(invalid_query(&headers));
    }
    let global = management_is_global(&mut db, &actor).await?;
    let owner_only = !global && page.agent_driver.is_some();
    let visible = if global || owner_only {
        None
    } else {
        Some(human_dialogue_scope(&mut db, actor.user.id, actor.role_id).await?)
    };
    let rows = sqlx::query_scalar(include_str!("management_read/profiles.sql"))
        .bind(actor.user.id)
        .bind(global)
        .bind(visible)
        .bind(page.agent_driver)
        .bind(None::<i32>)
        .bind(owner_only)
        .bind(page.limit)
        .bind(page.skip)
        .fetch_all(&mut *db)
        .await?;
    db.commit().await?;
    Ok(Json(rows))
}

async fn detail(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path(id): Path<i32>,
) -> Result<Json<Value>, ApiError> {
    let mut db = snapshot(&state.pool).await?;
    require_read(&mut db, &actor, &headers).await?;
    let global = management_is_global(&mut db, &actor).await?;
    if !global && !lock_human_dialogue_for_role(&mut db, id, actor.user.id, actor.role_id).await? {
        return Err(missing_agent(&headers));
    }
    let profile = profile_in(&mut db, actor.user.id, global, id)
        .await?
        .ok_or_else(|| missing_agent(&headers))?;
    db.commit().await?;
    Ok(Json(profile))
}

/// Render one profile after the caller has checked its live access.
pub(super) async fn profile_in(
    db: &mut PgConnection,
    viewer: i32,
    global: bool,
    id: i32,
) -> Result<Option<Value>, sqlx::Error> {
    sqlx::query_scalar(include_str!("management_read/profiles.sql"))
        .bind(viewer)
        .bind(global)
        .bind(None::<Vec<i32>>)
        .bind(None::<String>)
        .bind(id)
        .bind(false)
        .bind(1_i64)
        .bind(0_i64)
        .fetch_optional(&mut *db)
        .await
}

async fn selection(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    query: Result<Query<SelectionQuery>, QueryRejection>,
) -> Result<Json<Vec<AgentOption>>, ApiError> {
    let Query(query) = query.map_err(|_| invalid_query(&headers))?;
    let mut db = snapshot(&state.pool).await?;
    let (visible, owner) = match query.scope {
        Scope::Catalogue | Scope::Dialogue => (
            Some(human_dialogue_scope(&mut db, actor.user.id, actor.role_id).await?), None,
        ),
        Scope::Management => (
            None, (!management_is_global(&mut db, &actor).await?).then_some(actor.user.id),
        ),
        Scope::Teams => {
            if !authorize::lock_any(&mut db, actor.user.id, actor.role_id, TEAM_ACCESS).await? {
                return Err(ApiError::new(StatusCode::FORBIDDEN, localized(&headers, [
                    "Team access required", "Accès aux équipes requis", "需要访问团队的权限",
                ])));
            }
            (None, None)
        }
    };
    let options = sqlx::query_as(include_str!("management_read/selection.sql"))
        .bind(visible)
        .bind(owner)
        .bind(matches!(query.scope, Scope::Catalogue | Scope::Management))
        .bind(query.scope == Scope::Management)
        .fetch_all(&mut *db)
        .await?;
    db.commit().await?;
    Ok(Json(options))
}

async fn avatar(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path(id): Path<i32>,
) -> Result<Response, ApiError> {
    let mut db = snapshot(&state.pool).await?;
    let teams = authorize::lock_any(&mut db, actor.user.id, actor.role_id, TEAM_ACCESS).await?;
    if !teams && !lock_human_dialogue_for_role(&mut db, id, actor.user.id, actor.role_id).await? {
        return Err(missing_agent(&headers));
    }
    let (mime,bytes) = avatar_content(&mut db,id).await?
        .filter(|(_,bytes)| !bytes.is_empty())
        .ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, localized(&headers, [
            "Avatar not found", "Avatar introuvable", "未找到头像",
        ])))?;
    db.commit().await?;
    Ok(([(header::CONTENT_TYPE, mime), (header::CACHE_CONTROL, "private, no-cache")], bytes)
        .into_response())
}

/// Read only after authorizing this Agent in the same snapshot. The caller
/// owns the cache policy and may require a stricter role than Agent reads.
pub(crate) async fn avatar_content(
    db: &mut PgConnection,
    id: i32,
) -> Result<Option<(&'static str,Vec<u8>)>, sqlx::Error> {
    let Some(bytes) = sqlx::query_scalar::<_, Option<Vec<u8>>>(
        "SELECT avatar FROM public.agents WHERE id = $1 AND deleted_at IS NULL",
    )
    .bind(id)
    .fetch_optional(db)
    .await?
    .flatten()
    else { return Ok(None); };
    let mime = if bytes.starts_with(b"\x89PNG") {
        "image/png"
    } else if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        "image/gif"
    } else if bytes.starts_with(b"RIFF") && bytes.get(8..12) == Some(b"WEBP") {
        "image/webp"
    } else {
        "image/jpeg"
    };
    Ok(Some((mime,bytes)))
}

#[cfg(test)]
mod tests;
