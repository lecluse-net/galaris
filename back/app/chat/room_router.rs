//! Create a private, direct text room using the existing Chat REST contract.

use axum::{
    Json, Router,
    extract::{State, rejection::JsonRejection},
    http::{HeaderMap, StatusCode},
    routing::post,
};
use serde::Deserialize;
use uuid::Uuid;

use super::preference_router::boolean;
use crate::{
    app::{
        agent::dialogue::lock_human_dialogue_for_role,
        messenger::{
            native_history::{self, Room},
            native_input::channel_enabled,
            native_room,
        },
        topic,
    },
    core::{
        authorize,
        http::{ApiError, AppState, localized},
        user::Actor,
    },
};

const MANAGE: &str = "CHAT_MANAGE";
const EDIT_TOPIC: &str = "TOPIC_EDIT";

pub(crate) fn routes() -> Router<AppState> {
    Router::new().route("/api/chat/rooms", post(create))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RoomCreate {
    agent_id: i32,
    label: Option<String>,
    topic_id: Option<Uuid>,
    document_id: Option<Uuid>,
    object_uri: Option<String>,
    #[serde(default = "show_last_message")]
    show_last_message: serde_json::Value,
}

fn show_last_message() -> serde_json::Value {
    serde_json::Value::Bool(true)
}

async fn create(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    body: Result<Json<RoomCreate>, JsonRejection>,
) -> Result<(StatusCode, Json<Room>), ApiError> {
    authorize::require_any(&state.pool, &actor, &headers, &[MANAGE]).await?;
    let Json(body) = body.map_err(|_| invalid(&headers))?;
    let show_last_message = boolean(body.show_last_message, "show_last_message")?;
    let label = body.label.as_deref().map(str::trim);
    if body.agent_id <= 0
        || label.is_some_and(|label| {
            label.is_empty() || label.contains('\0') || label.chars().count() > 500
        })
    {
        return Err(invalid(&headers));
    }

    let mut db = state.pool.begin().await?;
    let connection = native_room::lock_connection(&mut db, body.agent_id).await?;
    if authorize::lock_grant_language(&mut db, &actor, &[MANAGE]).await?.is_none() {
        return Err(forbidden(&headers));
    }
    if !channel_enabled(&mut db).await? {
        return Err(ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            localized(
                &headers,
                [
                    "Chat is disabled.",
                    "Le Chat est désactivé.",
                    "聊天功能已停用。",
                ],
            ),
        ));
    }
    let connection = connection.ok_or_else(|| not_found(&headers))?;
    if !lock_human_dialogue_for_role(&mut db, body.agent_id, actor.user.id, actor.role_id).await? {
        return Err(not_found(&headers));
    }
    if let Some(readers) = super::context::readers(&mut db, &actor, body.object_uri.as_deref(), body.document_id).await? {
        if !readers.contains(&body.agent_id) {
            return Err(ApiError::new(
                StatusCode::FORBIDDEN,
                "Conversation access denied.",
            ));
        }
    }
    if let Some(topic_id) = body.topic_id {
        if authorize::lock_grant_language(&mut db, &actor, &[EDIT_TOPIC])
            .await?
            .is_none()
        {
            return Err(forbidden(&headers));
        }
        if !topic::lock_existing(&mut db, topic_id).await? {
            return Err(ApiError::new(
                StatusCode::UNPROCESSABLE_ENTITY,
                localized(
                    &headers,
                    ["Topic not found.", "Sujet introuvable.", "未找到主题。"],
                ),
            ));
        }
    }

    let room_id = connection
        .create(
            &mut db,
            actor.user.id,
            label,
            body.topic_id,
            show_last_message,
        )
        .await?
        .ok_or_else(|| not_found(&headers))?;
    let membership = native_history::membership(&mut db, room_id, actor.user.id)
        .await?
        .ok_or_else(|| not_found(&headers))?;
    let room = native_history::room(&mut db, membership, true).await?;
    crate::core::events::Fact::ChatRoomCreated.commit(db).await?;
    Ok((StatusCode::CREATED, Json(room)))
}

fn invalid(headers: &HeaderMap) -> ApiError {
    ApiError::new(
        StatusCode::UNPROCESSABLE_ENTITY,
        localized(
            headers,
            [
                "Invalid Chat room.",
                "Salon de Chat invalide.",
                "聊天室无效。",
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
                "Chat room creation denied.",
                "Création du salon refusée.",
                "无权创建聊天室。",
            ],
        ),
    )
}

fn not_found(headers: &HeaderMap) -> ApiError {
    ApiError::new(
        StatusCode::NOT_FOUND,
        localized(
            headers,
            [
                "Resource not found.",
                "Ressource introuvable.",
                "未找到资源。",
            ],
        ),
    )
}
