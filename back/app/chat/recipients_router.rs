//! Discover native Chat recipients under the current contact policy.

use axum::{
    Json, Router,
    extract::{Path, Query, State, rejection::QueryRejection},
    http::{HeaderMap, StatusCode},
    routing::get,
};
use serde::{Deserialize, Serialize};
use sqlx::{Postgres, Transaction};
use uuid::Uuid;

use super::{
    history_router::{RoomReadError, retry_room_read},
    message_router::language_code,
};
use crate::{
    app::{
        agent::dialogue::{human_dialogue_scope, human_dialogue_subset, lock_human_dialogue_for_role},
        conversation::{
            deep_text_admission, work_command::admission as work_admission,
            text_admission::TextRejection,
        },
        messenger::{
            native_history::direct_room_agent,
            native_input::{channel_enabled, chat_settings, target_enabled, text_target_for_snapshot},
            native_recipients::{self, RecipientCatalog},
        },
    },
    core::{
        authorize,
        http::{ApiError, AppState, localized},
        user::{Actor, LocalizedAccount},
    },
};

const ACCESS: &str = "CHAT_ACCESS";
pub(super) const CALL: &str = "CHAT_CALL";
const SEND: &str = "CHAT_SEND";
const STATUS_PRIVILEGES: &[&str] = &[ACCESS, "MESSAGING_CONFIG_ACCESS", "MESSAGING_CONFIG_EDIT"];

pub(super) mod calls;
mod presentation;

fn directory_routes() -> Router<AppState> {
    Router::new()
        .route("/api/chat/recipients", get(recipients))
        .route("/api/chat/status", get(status))
        .route("/api/chat/viewer-agents", get(presentation::viewers))
        .route("/api/chat/agents/{agent_id}/avatar", get(presentation::avatar))
        .route("/api/chat/agents/{agent_id}/profile", get(presentation::profile))
}

#[cfg(test)]
pub(super) fn presentation_routes() -> Router<AppState> {
    directory_routes()
        .route("/api/chat/rooms/{room_id}/commands", get(presentation::commands))
        .merge(calls::routes())
}

pub(crate) fn routes() -> Router<AppState> {
    directory_routes()
        .route("/api/chat/rooms/{room_id}/commands", get(commands))
        .merge(super::calls::routes())
}

#[derive(Deserialize)]
#[serde(default)]
struct RecipientQuery {
    search: String,
    page: i64,
    page_size: Option<i64>,
    document_id: Option<Uuid>,
    object_uri: Option<String>,
}

impl Default for RecipientQuery {
    fn default() -> Self {
        Self {
            search: String::new(),
            page: 1,
            page_size: None,
            document_id: None,
            object_uri: None,
        }
    }
}

async fn recipients(
    State(state): State<AppState>,
    LocalizedAccount(actor, headers): LocalizedAccount,
    query: Result<Query<RecipientQuery>, QueryRejection>,
) -> Result<Json<RecipientCatalog>, ApiError> {
    let mut db = authorize_snapshot(&state, &actor, &headers, &[ACCESS]).await?;
    let Query(query) = query.map_err(|_| invalid(&headers))?;
    if query.search.chars().count() > 200
        || query.search.contains('\0')
        || query.page <= 0
        || query
            .page_size
            .is_some_and(|size| !(1..=500).contains(&size))
    {
        return Err(invalid(&headers));
    }
    if !channel_enabled(&mut db).await? {
        return Err(ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "Chat is disabled.",
        ));
    }
    let readers = super::context::readers(
        &mut db, &actor, query.object_uri.as_deref(), query.document_id,
    ).await?;
    let agent_ids = match readers {
        Some(readers) => human_dialogue_subset(&mut db, actor.user.id, actor.role_id, &readers).await?,
        None => human_dialogue_scope(&mut db, actor.user.id, actor.role_id).await?,
    };
    let catalog = native_recipients::list(
        &mut db,
        actor.user.id,
        &agent_ids,
        &query.search,
        query.page,
        query.page_size,
    )
    .await?;
    db.commit().await?;
    Ok(Json(catalog))
}

#[derive(Serialize)]
struct ChatStatus {
    enabled: bool,
    chat_enabled: bool,
    max_attachment_bytes: u64,
    page_sizes: [u16; 5],
}

async fn status(
    State(state): State<AppState>,
    LocalizedAccount(actor, headers): LocalizedAccount,
) -> Result<Json<ChatStatus>, ApiError> {
    let mut db = authorize_snapshot(&state, &actor, &headers, STATUS_PRIVILEGES).await?;
    let (chat_enabled, max_attachment_bytes) = chat_settings(&mut db).await?;
    db.commit().await?;
    Ok(Json(ChatStatus {
        enabled: true,
        chat_enabled,
        max_attachment_bytes,
        page_sizes: [10, 20, 50, 100, 500],
    }))
}

pub(super) async fn authorize_snapshot<'a>(
    state: &'a AppState,
    actor: &Actor,
    headers: &HeaderMap,
    privileges: &[&str],
) -> Result<Transaction<'a, Postgres>, ApiError> {
    retry_room_read(|| lock_snapshot(state, actor, headers, privileges)).await
}

/// Acquire the role, active account and session once per repeatable read.
/// A separate check is only needed to distinguish the two denial responses.
pub(super) async fn lock_snapshot(
    state: &AppState,
    actor: &Actor,
    headers: &HeaderMap,
    privileges: &[&str],
) -> Result<Transaction<'static, Postgres>, RoomReadError> {
    let mut db = state.pool.begin_with("BEGIN ISOLATION LEVEL REPEATABLE READ")
        .await?;
    if authorize::lock_grant_language(&mut db, actor, privileges).await?.is_some() {
        return Ok(db);
    }
    if !authorize::check_any_in(&mut *db, actor, privileges).await? {
        return Err(RoomReadError::Api(authorize::missing_privileges(headers, privileges)));
    }
    Err(RoomReadError::Api(ApiError::new(
        StatusCode::FORBIDDEN,
        localized(
            headers,
            [
                "Chat access denied.",
                "Accès au Chat refusé.",
                "没有访问聊天功能的权限。",
            ],
        ),
    )))
}

#[derive(Serialize)]
struct ChatCommands {
    commands: Vec<&'static str>,
}

async fn authorize_commands<'a>(
    state: &'a AppState,
    actor: &Actor,
    room: Uuid,
    headers: &HeaderMap,
) -> Result<(Transaction<'a, Postgres>, i32), RoomReadError> {
    let (mut db, agent_id) =
        lock_direct_room(state, actor, headers, room, ACCESS, StatusCode::FORBIDDEN).await?;
    if !lock_human_dialogue_for_role(&mut db, agent_id, actor.user.id, actor.role_id).await? {
        return Err(RoomReadError::Api(ApiError::new(
            StatusCode::FORBIDDEN,
            "Chat room access denied.",
        )));
    }
    Ok((db, agent_id))
}

async fn commands(
    State(state): State<AppState>,
    actor: Actor,
    Path(room): Path<Uuid>,
    headers: HeaderMap,
) -> Result<Json<ChatCommands>, ApiError> {
    retry_room_read(|| command_list(&state, &actor, room, &headers)).await
}

async fn command_list(
    state: &AppState,
    actor: &Actor,
    room: Uuid,
    headers: &HeaderMap,
) -> Result<Json<ChatCommands>, RoomReadError> {
    let (mut db, _) = authorize_commands(state, actor, room, headers).await?;
    let mut commands = Vec::new();
    if let Some(target) = text_target_for_snapshot(&mut db, room, actor.user.id).await?
        && channel_enabled(&mut db).await?
        && target_enabled(&mut db, &target).await?
    {
        let deep_enabled = deep_text_admission::mode_enabled(&mut db, room).await?;
        let encryption = state.encryption.as_deref();
        if !deep_enabled
            && let Some(language) = authorize::lock_grant_language(&mut db, actor, &[SEND]).await?
            && language.as_deref().and_then(language_code) != Some("zh")
            && work_admission::ready(&mut db, &target, encryption)
                .await
                .map_err(command_error)?
        {
            commands.push("work");
            if matches!(
                crate::app::agent::lock_driver(&mut db, target.agent_id).await?.as_deref(),
                Some("internal" | "claude_embedded")
            ) {
                commands.extend(["exec", "plan"]);
            }
            commands.extend(["standard", "high", "effort"]);
        }
        if deep_text_admission::command_available(
            &mut db,
            &target,
            deep_enabled,
            actor.user.language.as_deref().unwrap_or("en"),
            encryption,
        )
        .await
        .map_err(command_error)?
        {
            commands.push("deep");
        }
    }
    db.commit().await?;
    Ok(Json(ChatCommands { commands }))
}

fn command_error(error: TextRejection) -> RoomReadError {
    match error {
        TextRejection::Storage(error) => RoomReadError::Database(error),
        _ => RoomReadError::Api(ApiError::internal()),
    }
}

pub(super) async fn authorize_direct_room<'a>(
    state: &'a AppState,
    actor: &Actor,
    headers: &HeaderMap,
    room: Uuid,
    privilege: &str,
    missing: StatusCode,
) -> Result<(Transaction<'a, Postgres>, i32), ApiError> {
    retry_room_read(|| lock_direct_room(state, actor, headers, room, privilege, missing)).await
}

async fn lock_direct_room<'a>(
    state: &'a AppState,
    actor: &Actor,
    headers: &HeaderMap,
    room: Uuid,
    privilege: &str,
    missing: StatusCode,
) -> Result<(Transaction<'a, Postgres>, i32), RoomReadError> {
    let mut db = lock_snapshot(state, actor, headers, &[privilege]).await?;
    let agent_id = direct_room_agent(&mut db, room, actor.user.id)
        .await?
        .ok_or_else(|| RoomReadError::Api(ApiError::new(missing, "Chat room unavailable.")))?;
    Ok((db, agent_id))
}

fn invalid(headers: &HeaderMap) -> ApiError {
    ApiError::new(
        StatusCode::UNPROCESSABLE_ENTITY,
        localized(
            headers,
            [
                "Invalid Chat recipient filters.",
                "Filtres de destinataires de Chat invalides.",
                "聊天接收者筛选无效。",
            ],
        ),
    )
}

#[cfg(test)]
mod tests;
