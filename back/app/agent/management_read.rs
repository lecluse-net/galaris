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
use sqlx::{PgConnection, PgPool, Postgres, Transaction, types::Json as SqlJson};
use std::sync::LazyLock;

use super::dialogue::{self, lock_human_dialogue_for_role};
use crate::core::{
    authorize,
    http::{ApiError, AppState, localized},
    user::team::Team,
    user::Actor,
};

pub(super) mod options;

static PROFILES: LazyLock<String> =
    LazyLock::new(|| {
        dialogue::with_contacts(include_str!("management_read/profiles.sql"))
            .replace("{labels}", super::configuration::catalogue().profile_labels)
    });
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

#[derive(Serialize)]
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
    pool.begin_with("BEGIN ISOLATION LEVEL REPEATABLE READ").await
}

/// Return the global management grant pinned with the read privilege.
async fn require_read(
    db: &mut Transaction<'_, Postgres>, actor: &Actor, headers: &HeaderMap,
) -> Result<bool, ApiError> {
    let grants = authorize::lock_granted_codes_in(
        db, actor.user.id, actor.role_id, &["AGENT_ACCESS", "AGENT_EDIT", "AGENT_MANAGE_ALL"],
    ).await?;
    if grants.contains("AGENT_ACCESS") || grants.contains("AGENT_EDIT") {
        return Ok(grants.contains("AGENT_MANAGE_ALL"));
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
    let global = require_read(&mut db, &actor, &headers).await?;
    let Query(page) = query.map_err(|_| invalid_query(&headers))?;
    if page.skip < 0 || page.limit < 1 {
        return Err(invalid_query(&headers));
    }
    let rows = profiles(&mut db, actor.user.id, global, Profiles::Page(page)).await?;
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
    let global = require_read(&mut db, &actor, &headers).await?;
    if !global && !dialogue::lock_local_contact(&mut db, id, actor.user.id).await? {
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
    Ok(profiles(db, viewer, global, Profiles::Authorized(id)).await?.pop())
}

enum Profiles {
    Page(AgentPage),
    Authorized(i32),
}

/// The single-profile path follows a locked admission, including delegated
/// administration. A list is restricted to contacts unless the viewer manages
/// everyone. Filtering by a driver must never disclose a peer's configuration.
async fn profiles(
    db: &mut PgConnection,
    viewer: i32,
    global: bool,
    query: Profiles,
) -> Result<Vec<Value>, sqlx::Error> {
    let (page, id) = match query {
        Profiles::Page(page) => (page, None),
        Profiles::Authorized(id) => (AgentPage { limit: 1, ..AgentPage::default() }, Some(id)),
    };
    let owner_only = !global && page.agent_driver.is_some();
    sqlx::query_scalar(PROFILES.as_str())
        .bind(viewer)
        .bind(global)
        .bind(id.is_none() && !global && !owner_only)
        .bind(page.agent_driver)
        .bind(id)
        .bind(owner_only)
        .bind(page.limit)
        .bind(page.skip)
        .fetch_all(db)
        .await
}

async fn selection(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    query: Result<Query<SelectionQuery>, QueryRejection>,
) -> Result<Json<Vec<AgentOption>>, ApiError> {
    let Query(query) = query.map_err(|_| invalid_query(&headers))?;
    let options = if query.scope == Scope::Teams {
        let directory = options::teams(&state.pool, &actor).await?.ok_or_else(|| {
            ApiError::new(StatusCode::FORBIDDEN, localized(&headers, [
                "Team access required", "Accès aux équipes requis", "需要访问团队的权限",
            ]))
        })?;
        directory.iter().map(|row| AgentOption {
            id: row.id,
            agent_id: row.id,
            label: row.label.trim_matches(' ').to_owned(),
            has_avatar: row.has_avatar,
            updated_at: None,
            driver: None,
            teams: row.teams.clone(),
        }).collect()
    } else {
        let mut db = snapshot(&state.pool).await?;
        let management = query.scope == Scope::Management;
        let global = authorize::lock_any(&mut db, actor.user.id, actor.role_id, MANAGE_ALL).await?;
        let rows = options::select(
            &mut *db,
            (!management).then_some(actor.user.id),
            global,
            (management && !global).then_some(actor.user.id),
            query.scope != Scope::Dialogue,
            management,
        ).await?;
        db.commit().await?;
        rows.into_iter().map(|row| AgentOption {
            id: row.id,
            agent_id: row.id,
            label: row.label.trim_matches(' ').to_owned(),
            has_avatar: row.has_avatar,
            updated_at: row.updated_at,
            driver: row.driver,
            teams: row.teams,
        }).collect()
    };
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
    Ok(Some((avatar_mime(&bytes), bytes)))
}

pub(super) fn avatar_mime(bytes: &[u8]) -> &'static str {
    if bytes.starts_with(b"\x89PNG") {
        "image/png"
    } else if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        "image/gif"
    } else if bytes.starts_with(b"RIFF") && bytes.get(8..12) == Some(b"WEBP") {
        "image/webp"
    } else {
        "image/jpeg"
    }
}
