//! Human repository registration preserves the exact checkout and its grants.

use std::path::Path as LocalPath;

use axum::{
    Json, Router,
    extract::{Path, Query, State},
    http::{HeaderMap, StatusCode},
    routing::{get, post},
};
use serde::{Deserialize, Serialize};
use sqlx::{Postgres, Transaction};
use uuid::Uuid;

use crate::{
    app::{
        console::{BoundConsole, ConsoleError},
        file_share,
    },
    core::{
        authorize,
        http::{ApiError, AppState},
        user::Actor,
    },
};

const ACCESS: &[&str] = &["CODE_ACCESS"];
mod rooms;
mod store;

pub(crate) fn routes() -> Router<AppState> {
    Router::new()
        .merge(rooms::routes())
        .route("/api/code/agents/{agent}/repository", post(register))
        .route("/api/code/workspaces/{id}", get(workspace))
        .route("/api/code/rooms/{room}", get(room_workspaces))
}

#[derive(Deserialize)]
struct Repository {
    uri: String,
}

#[derive(Serialize)]
struct Workspace {
    id: Uuid,
    uri: String,
    label: String,
    mode: String,
}

fn unavailable() -> ApiError {
    ApiError::new(StatusCode::FORBIDDEN, "Repository unavailable")
}
fn invalid() -> ApiError {
    ApiError::new(
        StatusCode::UNPROCESSABLE_ENTITY,
        "code_directory_not_repository",
    )
}
fn offline() -> ApiError {
    ApiError::new(StatusCode::SERVICE_UNAVAILABLE, "code_editor_unavailable")
}

impl Workspace {
    fn new(id: Uuid, label: String, mode: String) -> Self {
        Self {
            id,
            uri: format!("galaris://code/{id}"),
            label,
            mode,
        }
    }
}

async fn register(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path(agent): Path<i32>,
    Query(body): Query<Repository>,
) -> Result<Json<Workspace>, ApiError> {
    actor.require_active_web_session(&headers)?;
    authorize::require_any(&state.pool, &actor, &headers, ACCESS).await?;
    register_for(&state, &actor, &headers, agent, &body, None).await
}

async fn register_for(
    state: &AppState,
    actor: &Actor,
    headers: &HeaderMap,
    agent: i32,
    body: &Repository,
    room: Option<rooms::Room<'_>>,
) -> Result<Json<Workspace>, ApiError> {
    if body.uri.chars().count() > 4096
        || !body.uri.starts_with("console://")
        || body.uri[10..]
            .split('/')
            .next()
            .is_some_and(|s| s.contains('@'))
    {
        return Err(invalid());
    }
    let preview = room.is_some_and(|room| room.preview.is_some());
    let path = file_share::console_path(&body.uri)
        .ok_or_else(|| if preview { rooms::missing() } else { invalid() })?;
    let encryption = state.encryption.as_deref().ok_or_else(offline)?;

    let (registration, console, files) = store::Registration::prepare(
        &state.pool, agent, actor.user.id, encryption, preview,
    ).await?;
    if let Some(files) = files
        && !files
            .file_info(path.clone(), false, 0)
            .await
            .is_ok_and(|entry| entry.is_dir)
    {
        return Err(rooms::missing());
    }
    let target = console
        .discover_repository(path)
        .await
        .map_err(|error| match error {
            ConsoleError::Changed | ConsoleError::Configuration => invalid(),
            ConsoleError::Unavailable => unavailable(),
            ConsoleError::Transport => {
                ApiError::new(StatusCode::SERVICE_UNAVAILABLE, "code_console_unreachable")
            }
            ConsoleError::Storage => offline(),
        })?;

    let mut tx = state.pool.begin().await?;
    actor.lock_grant(&mut tx, headers, ACCESS).await?;
    if let Some(room) = room
        && room.agent(&mut tx, actor).await? != agent
    {
        return Err(unavailable());
    }
    let workspace = registration.register(&mut tx, &target, encryption).await?;
    if let Some(room) = room {
        super::displays::Display {
            workspace: workspace.id,
            room: room.id,
            work: None,
            file: None,
            view: "files",
        }.request(&mut tx).await?;
    }
    tx.commit().await?;
    Ok(Json(workspace))
}

pub(super) fn label(home: &str, root: &str) -> Option<String> {
    let path = LocalPath::new(root).strip_prefix(home).ok()?;
    path.to_str()
        .filter(|part| !part.is_empty())
        .map(str::to_owned)
}

async fn workspace(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
) -> Result<Json<Workspace>, ApiError> {
    authorize::require_any(&state.pool, &actor, &headers, ACCESS).await?;
    store::by_id(&state.pool, actor.user.id, id)
        .await?
        .map(Json)
        .ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, "Repository unavailable"))
}

async fn room_workspaces(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path(room): Path<Uuid>,
) -> Result<Json<Vec<Workspace>>, ApiError> {
    authorize::require_any(&state.pool, &actor, &headers, ACCESS).await?;
    Ok(Json(store::recent(&state.pool, actor.user.id, room).await?))
}

#[cfg(test)]
mod tests;
