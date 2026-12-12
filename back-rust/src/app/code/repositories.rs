//! Human repository registration preserves the exact checkout and its grants.

use std::path::Path as LocalPath;

use axum::{
    Json, Router,
    extract::{Path, Query, State},
    http::{HeaderMap, StatusCode},
    routing::{get, post},
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use sqlx::{Postgres, Transaction};
use uuid::Uuid;

use crate::{
    app::{
        connection,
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

pub(crate) fn routes() -> Router<AppState> {
    coexist_routes()
}

pub(crate) fn coexist_routes() -> Router<AppState> {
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

    let mut tx = state.pool.begin().await?;
    sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ READ ONLY")
        .execute(&mut *tx)
        .await?;
    let files = if preview {
        let (_, files, _) = crate::app::console::ConsoleFiles::open_for_agent(
            &mut tx,
            agent,
            Some(encryption),
            false,
        )
        .await?
        .ok_or_else(rooms::missing)?;
        Some(files)
    } else {
        None
    };
    let (connection, owner) = registration_context(&mut tx, actor, agent, false).await?;
    let console = BoundConsole::resolve(&mut tx, connection, agent, encryption)
        .await
        .map_err(|_| offline())?;
    tx.commit().await?;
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
    let current = registration_context(&mut tx, actor, agent, true).await?;
    if current != (connection, owner)
        || !BoundConsole::resolve(&mut tx, connection, agent, encryption)
            .await
            .map_err(|_| offline())?
            .matches(&target.checkout)
    {
        return Err(unavailable());
    }
    let checkout = &target.checkout;
    // Same lock key as the Python writer. Never recreate a revoked grant on
    // an already registered repository, even when the caller owns the Agent.
    let digest = hex::encode(Sha256::digest(format!("{connection}:{}", checkout.root)));
    let lock = i64::from_str_radix(&digest[..15], 16).map_err(|_| ApiError::internal())?;
    sqlx::query("SELECT pg_advisory_xact_lock($1)")
        .bind(lock)
        .execute(&mut *tx)
        .await?;
    let existing: Option<Uuid> = sqlx::query_scalar(
        "SELECT id FROM public.code_workspaces WHERE connection_id=$1 AND root=$2 AND generation=$3",
    ).bind(connection).bind(&checkout.root).bind(&checkout.generation).fetch_optional(&mut *tx).await?;
    let (id, mode) = if let Some(id) = existing {
        let grants:Option<(String,bool)> = sqlx::query_as(
            "SELECT g.mode,EXISTS(SELECT FROM public.code_grants a WHERE a.workspace_id=$1 AND a.agent_id=$2 FOR SHARE)
             FROM public.code_grants g WHERE g.workspace_id=$1 AND g.user_id=$3 FOR SHARE OF g",
        ).bind(id).bind(agent).bind(actor.user.id).fetch_optional(&mut *tx).await?;
        let (mode, true) = grants.ok_or_else(unavailable)? else {
            return Err(unavailable());
        };
        (id, mode)
    } else {
        if actor.user.id != owner {
            return Err(unavailable());
        }
        let id = Uuid::new_v4();
        let name = LocalPath::new(&checkout.root)
            .file_name()
            .and_then(|value| value.to_str())
            .ok_or_else(invalid)?
            .chars()
            .take(200)
            .collect::<String>();
        sqlx::query("INSERT INTO public.code_workspaces
            (id,connection_id,agent_id,owner_user_id,label,root,home,git_paths,generation,connection_fingerprint,branch,head)
            VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12)")
            .bind(id).bind(connection).bind(agent).bind(owner).bind(name).bind(&checkout.root).bind(&checkout.home)
            .bind(sqlx::types::Json(&checkout.git_paths)).bind(&checkout.generation).bind(&checkout.connection_fingerprint)
            .bind(target.branch.as_ref().map(|branch| branch.chars().take(300).collect::<String>())).bind(&target.head)
            .execute(&mut *tx).await?;
        sqlx::query(
            "INSERT INTO public.code_grants(id,workspace_id,user_id,agent_id,mode)
            VALUES($1,$2,$3,NULL,'edit'),($4,$2,NULL,$5,'edit')",
        )
        .bind(Uuid::new_v4())
        .bind(id)
        .bind(owner)
        .bind(Uuid::new_v4())
        .bind(agent)
        .execute(&mut *tx)
        .await?;
        (id, "edit".to_owned())
    };
    let label = label(&checkout.home, &checkout.root).ok_or_else(invalid)?;
    if let Some(room) = room {
        super::presentation::link(&mut tx, id, room.id, None, None, "files").await?;
    }
    tx.commit().await?;
    Ok(Json(Workspace::new(id, label, mode)))
}

async fn registration_context(
    tx: &mut Transaction<'_, Postgres>,
    actor: &Actor,
    agent: i32,
    lock: bool,
) -> Result<(i32, i32), ApiError> {
    let owner: Option<i32> = sqlx::query_scalar(if lock {
        "SELECT user_id FROM public.agents WHERE id=$1 AND deleted_at IS NULL FOR SHARE"
    } else {
        "SELECT user_id FROM public.agents WHERE id=$1 AND deleted_at IS NULL"
    })
    .bind(agent)
    .fetch_optional(&mut **tx)
    .await?;
    let owner = owner.ok_or_else(unavailable)?;
    let id = connection::runtime::select_console_account(tx, agent, lock)
        .await?
        .ok_or_else(unavailable)?;
    if owner!=actor.user.id && !sqlx::query_scalar::<_,bool>(
        "SELECT EXISTS(SELECT FROM public.code_workspaces w JOIN public.code_grants g ON g.workspace_id=w.id
         WHERE w.connection_id=$1 AND w.agent_id=$2 AND g.user_id=$3)",
    ).bind(id).bind(agent).bind(actor.user.id).fetch_one(&mut **tx).await? {
        return Err(unavailable());
    }
    Ok((id, owner))
}

pub(super) fn label(home: &str, root: &str) -> Option<String> {
    let path = LocalPath::new(root).strip_prefix(home).ok()?;
    path.to_str()
        .filter(|part| !part.is_empty())
        .map(str::to_owned)
}

type WorkspaceRow = (Uuid, String, String, String);

fn project((id, home, root, mode): WorkspaceRow) -> Option<Workspace> {
    label(&home, &root).map(|name| Workspace::new(id, name, mode))
}

async fn workspace(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
) -> Result<Json<Workspace>, ApiError> {
    authorize::require_any(&state.pool, &actor, &headers, ACCESS).await?;
    let found: Option<WorkspaceRow> = sqlx::query_as(
        "SELECT w.id,w.home,w.root,g.mode FROM public.code_workspaces w
         JOIN public.code_grants g ON g.workspace_id=w.id AND g.user_id=$2 WHERE w.id=$1",
    )
    .bind(id)
    .bind(actor.user.id)
    .fetch_optional(&state.pool)
    .await?;
    found
        .and_then(project)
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
    // The room history is bounded before applying per-repository access.
    // Revoking a grant must not bring older links back into the list.
    let found: Vec<WorkspaceRow> = sqlx::query_as(
        "WITH recent AS (
             SELECT workspace_id,requested_at FROM public.code_conversation_links
             WHERE room_id=$1 ORDER BY requested_at DESC,workspace_id LIMIT 50
         )
         SELECT w.id,w.home,w.root,g.mode FROM recent l
         JOIN public.code_workspaces w ON w.id=l.workspace_id
         JOIN public.code_grants g ON g.workspace_id=w.id AND g.user_id=$2
         ORDER BY l.requested_at DESC,w.id",
    )
    .bind(room)
    .bind(actor.user.id)
    .fetch_all(&state.pool)
    .await?;
    Ok(Json(found.into_iter().filter_map(project).collect()))
}

#[cfg(test)]
mod tests;
