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
    message_router::{language_code, lock_chat_grant},
};
use crate::{
    app::{
        agent::dialogue::{human_dialogue_scope, lock_human_dialogue_for_role},
        conversation::{
            deep_text_admission, work_command::admission as work_admission,
            text_admission::TextRejection,
        },
        messenger::{
            native_history::direct_room_agent,
            native_input::{channel_enabled, target_enabled, text_target},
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
const CALL: &str = "CHAT_CALL";
const SEND: &str = "CHAT_SEND";
const STATUS_PRIVILEGES: &[&str] = &[ACCESS, "MESSAGING_CONFIG_ACCESS", "MESSAGING_CONFIG_EDIT"];

mod calls;
mod presentation;

fn directory_routes() -> Router<AppState> {
    Router::new()
        .route("/api/chat/recipients", get(recipients))
        .route("/api/chat/status", get(status))
        .route("/api/chat/viewer-agents", get(presentation::viewers))
        .route("/api/chat/agents/{agent_id}/avatar", get(presentation::avatar))
        .route("/api/chat/agents/{agent_id}/profile", get(presentation::profile))
}

pub(super) fn presentation_routes() -> Router<AppState> {
    directory_routes()
        .route("/api/chat/rooms/{room_id}/commands", get(presentation::commands))
        .merge(calls::routes())
}

pub(crate) fn routes() -> Router<AppState> {
    directory_routes()
        .route("/api/chat/rooms/{room_id}/commands", get(commands))
        .route("/api/chat/rooms/{room_id}/calls/status", get(voice_status))
        .route("/api/chat/rooms/{room_id}/calls/active", get(active_call))
}

#[derive(Deserialize)]
#[serde(default)]
struct RecipientQuery {
    search: String,
    page: i64,
    page_size: Option<i64>,
    document_id: Option<Uuid>,
}

impl Default for RecipientQuery {
    fn default() -> Self {
        Self {
            search: String::new(),
            page: 1,
            page_size: None,
            document_id: None,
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
    let mut agent_ids = human_dialogue_scope(&mut db, actor.user.id, actor.role_id).await?;
    if let Some(document) = query.document_id {
        let readers = crate::app::document::chat_readers(&mut db, &actor, document).await?;
        let allowed: std::collections::HashSet<_> = readers.into_iter().collect();
        agent_ids.retain(|id| allowed.contains(id));
    }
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
    let chat_enabled = channel_enabled(&mut db).await?;
    let value = sqlx::query_scalar::<_, Option<String>>(
        "SELECT value FROM public.params WHERE name = 'MESSENGER_CONTENT_MAX_MB'",
    )
    .fetch_optional(&mut *db)
    .await?
    .flatten();
    let megabytes = value
        .as_deref()
        .and_then(|value| value.parse::<u64>().ok())
        .filter(|value| (1..=1000).contains(value))
        .unwrap_or(1000);
    db.commit().await?;
    Ok(Json(ChatStatus {
        enabled: true,
        chat_enabled,
        max_attachment_bytes: megabytes * 1_000_000,
        page_sizes: [10, 20, 50, 100, 500],
    }))
}

pub(super) async fn authorize_snapshot<'a>(
    state: &'a AppState,
    actor: &Actor,
    headers: &HeaderMap,
    privileges: &[&str],
) -> Result<Transaction<'a, Postgres>, ApiError> {
    authorize::require_any(&state.pool, actor, headers, privileges).await?;
    retry_room_read(|| lock_snapshot(state, actor, headers, privileges)).await
}

async fn lock_snapshot<'a>(
    state: &'a AppState,
    actor: &Actor,
    headers: &HeaderMap,
    privileges: &[&str],
) -> Result<Transaction<'a, Postgres>, RoomReadError> {
    let mut db = state.pool.begin().await?;
    sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ")
        .execute(&mut *db)
        .await?;
    for privilege in privileges {
        if lock_chat_grant(&mut db, actor, privilege).await?.is_some() {
            return Ok(db);
        }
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
) -> Result<(Transaction<'a, Postgres>, i32), ApiError> {
    let (mut db, agent_id) = authorize_direct_room(
        state,
        actor,
        headers,
        room,
        ACCESS,
        StatusCode::FORBIDDEN,
    )
    .await?;
    if !lock_human_dialogue_for_role(&mut db, agent_id, actor.user.id, actor.role_id).await? {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "Chat room access denied.",
        ));
    }
    Ok((db, agent_id))
}

async fn commands(
    State(state): State<AppState>,
    actor: Actor,
    Path(room): Path<Uuid>,
    headers: HeaderMap,
) -> Result<Json<ChatCommands>, ApiError> {
    let (mut db, _) = authorize_commands(&state, &actor, room, &headers).await?;
    let mut commands = Vec::new();
    if let Some(target) = text_target(&mut db, room, actor.user.id)
        .await
        .map_err(|_| ApiError::internal())?
        && channel_enabled(&mut db).await?
        && target_enabled(&mut db, &target).await?
    {
        let deep_enabled = deep_text_admission::mode_enabled(&mut db, room).await?;
        let encryption = state.encryption.as_deref();
        if !deep_enabled
            && let Some(language) = lock_chat_grant(&mut db, &actor, SEND).await?
            && language.as_deref().and_then(language_code) != Some("zh")
            && work_admission::ready(&mut db, &target, encryption)
                .await
                .map_err(command_error)?
        {
            commands.push("work");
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

fn command_error(error: TextRejection) -> ApiError {
    match error {
        TextRejection::Storage(error) => ApiError::from(error),
        _ => ApiError::internal(),
    }
}

#[derive(Serialize)]
struct VoiceCallStatus {
    available: bool,
    ice_servers: [(); 0],
}

async fn voice_status(
    State(state): State<AppState>,
    actor: Actor,
    Path(room): Path<Uuid>,
    headers: HeaderMap,
) -> Result<Json<VoiceCallStatus>, ApiError> {
    let (db, _) =
        authorize_direct_room(&state, &actor, &headers, room, CALL, StatusCode::NOT_FOUND).await?;
    db.commit().await?;
    Ok(Json(VoiceCallStatus {
        available: false,
        ice_servers: [],
    }))
}

async fn active_call(
    State(state): State<AppState>,
    actor: Actor,
    Path(room): Path<Uuid>,
    headers: HeaderMap,
) -> Result<Json<Option<()>>, ApiError> {
    let (db, _) =
        authorize_direct_room(&state, &actor, &headers, room, CALL, StatusCode::NOT_FOUND).await?;
    db.commit().await?;
    Ok(Json(None))
}

async fn authorize_direct_room<'a>(
    state: &'a AppState,
    actor: &Actor,
    headers: &HeaderMap,
    room: Uuid,
    privilege: &str,
    missing: StatusCode,
) -> Result<(Transaction<'a, Postgres>, i32), ApiError> {
    authorize::require_any(&state.pool, actor, headers, &[privilege]).await?;
    retry_room_read(|| async {
        let mut db = lock_snapshot(state, actor, headers, &[privilege]).await?;
        let agent_id = direct_room_agent(&mut db, room, actor.user.id)
            .await?
            .ok_or_else(|| RoomReadError::Api(ApiError::new(missing, "Chat room unavailable.")))?;
        Ok((db, agent_id))
    })
    .await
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
