use axum::{
    Json, Router,
    extract::{Query, State},
    http::{HeaderMap, StatusCode},
    routing::get,
};
use serde::Deserialize;
use uuid::Uuid;

use super::message_router::lock_chat_grant;
use crate::{
    app::messenger::native_room_list::{self, RoomFilters, RoomPage, RoomParticipant},
    core::{
        authorize,
        http::{ApiError, AppState, localized},
        user::Actor,
    },
};

const ACCESS: &str = "CHAT_ACCESS";

pub(crate) fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/chat/rooms", get(read_rooms))
        .route("/api/chat/rooms/participants", get(read_participants))
}

#[derive(Deserialize)]
#[serde(default)]
struct ListQuery {
    page: i64,
    page_size: i64,
    search: String,
    include_external: bool,
    include_archived: bool,
    recent_days: Option<i32>,
    unread_only: bool,
    agent_id: Option<i32>,
    document_id: Option<Uuid>,
    participant: Option<String>,
}

impl Default for ListQuery {
    fn default() -> Self {
        Self {
            page: 1,
            page_size: 50,
            search: String::new(),
            include_external: false,
            include_archived: false,
            recent_days: None,
            unread_only: false,
            agent_id: None,
            document_id: None,
            participant: None,
        }
    }
}

async fn read_rooms(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Query(query): Query<ListQuery>,
) -> Result<Json<RoomPage>, ApiError> {
    authorize::require_any(&state.pool, &actor, &headers, &[ACCESS]).await?;
    if query.page < 1
        || !(1..=500).contains(&query.page_size)
        || !valid_search(&query.search)
        || query
            .recent_days
            .is_some_and(|days| !(1..=365).contains(&days))
        || query.agent_id.is_some_and(|id| id < 1)
        || query
            .participant
            .as_deref()
            .is_some_and(|value| !valid_participant(value))
    {
        return Err(invalid_filters(&headers));
    }
    if query.agent_id.is_some() || query.document_id.is_some() {
        return Err(forbidden(&headers));
    }
    if query.include_external && !query.unread_only {
        return Err(ApiError::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            localized(
                &headers,
                [
                    "External Chat rooms are unavailable in the Rust backend.",
                    "Les salons Chat externes sont indisponibles dans le backend Rust.",
                    "Rust 后端暂不支持外部聊天室。",
                ],
            ),
        ));
    }
    let mut db = state.pool.begin().await?;
    sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ")
        .execute(&mut *db)
        .await?;
    if lock_chat_grant(&mut db, &actor, ACCESS).await?.is_none() {
        return Err(forbidden(&headers));
    }
    let rooms = native_room_list::list(
        &mut db,
        actor.user.id,
        actor.role_id,
        RoomFilters {
            page: query.page,
            page_size: query.page_size,
            search: &query.search,
            include_archived: query.include_archived,
            recent_days: query.recent_days,
            unread_only: query.unread_only,
            participant: query.participant.as_deref(),
        },
    )
    .await?;
    db.commit().await?;
    Ok(Json(rooms))
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct ParticipantsQuery {
    agent_id: Option<i32>,
    search: String,
}

async fn read_participants(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Query(query): Query<ParticipantsQuery>,
) -> Result<Json<Vec<RoomParticipant>>, ApiError> {
    authorize::require_any(&state.pool, &actor, &headers, &[ACCESS]).await?;
    if !valid_search(&query.search) || query.agent_id.is_some_and(|id| id < 1) {
        return Err(invalid_filters(&headers));
    }
    if query.agent_id.is_some() {
        return Err(forbidden(&headers));
    }
    let mut db = state.pool.begin().await?;
    if lock_chat_grant(&mut db, &actor, ACCESS).await?.is_none() {
        return Err(forbidden(&headers));
    }
    let participants =
        native_room_list::list_participants(&mut db, actor.user.id, &query.search).await?;
    db.commit().await?;
    Ok(Json(participants))
}

fn valid_search(value: &str) -> bool {
    !value.contains('\0') && value.chars().count() <= 200
}

fn valid_participant(value: &str) -> bool {
    if value.len() > 43 {
        return false;
    }
    match value.split_once(':') {
        Some(("agent" | "user", id)) => {
            matches!(id.as_bytes().first().copied(), Some(b'1'..=b'9'))
                && id.bytes().all(|b| b.is_ascii_digit())
        }
        Some(("member", id)) => {
            id.len() == 36 && id.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f' | b'-'))
        }
        _ => false,
    }
}

fn invalid_filters(headers: &HeaderMap) -> ApiError {
    ApiError::new(
        StatusCode::UNPROCESSABLE_ENTITY,
        localized(
            headers,
            [
                "Invalid Chat room filters.",
                "Filtres de salons Chat invalides.",
                "聊天室筛选条件无效。",
            ],
        ),
    )
}

fn forbidden(headers: &HeaderMap) -> ApiError {
    ApiError::new(
        StatusCode::FORBIDDEN,
        localized(
            headers,
            [
                "Chat room access denied.",
                "Accès au salon refusé.",
                "没有访问此聊天室的权限。",
            ],
        ),
    )
}

#[cfg(test)]
pub(in crate::app::chat) mod tests;
