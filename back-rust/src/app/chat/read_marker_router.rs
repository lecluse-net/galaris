use axum::{
    Json, Router,
    extract::{Path, Query, State, rejection::JsonRejection},
    http::{HeaderMap, StatusCode},
    routing::post,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use uuid::Uuid;

use super::message_router::lock_chat_grant;
use crate::{
    app::messenger::native_read_marker::{self, ReadMarker},
    core::{
        authorize,
        http::{ApiError, AppState, localized},
        user::Actor,
    },
};

const ACCESS: &str = "CHAT_ACCESS";

pub(crate) fn routes() -> Router<AppState> {
    Router::new().route("/api/chat/rooms/{room_id}/read", post(mark_read))
}

#[derive(Deserialize)]
struct ReadQuery {
    agent_id: Option<i32>,
}

#[derive(Deserialize)]
struct ReadInput {
    message_id: Option<Uuid>,
}

#[derive(Serialize)]
struct MutationResult {
    ok: bool,
}

async fn mark_read(
    State(state): State<AppState>,
    actor: Actor,
    Path(room): Path<Uuid>,
    Query(query): Query<ReadQuery>,
    headers: HeaderMap,
    body: Result<Json<Value>, JsonRejection>,
) -> Result<Json<MutationResult>, ApiError> {
    authorize::require_any(&state.pool, &actor, &headers, &[ACCESS]).await?;
    if query.agent_id.is_some() {
        return Err(forbidden(&headers));
    }
    let input = body
        .ok()
        .filter(|Json(value)| value.is_object())
        .and_then(|Json(value)| serde_json::from_value::<ReadInput>(value).ok())
        .ok_or_else(|| {
            ApiError::new(
                StatusCode::UNPROCESSABLE_ENTITY,
                localized(
                    &headers,
                    [
                        "Invalid Chat read marker.",
                        "Marqueur de lecture Chat invalide.",
                        "聊天已读标记无效。",
                    ],
                ),
            )
        })?;
    let mut db = state
        .pool
        .begin_with("BEGIN ISOLATION LEVEL READ COMMITTED")
        .await?;
    if lock_chat_grant(&mut db, &actor, ACCESS).await?.is_none() {
        return Err(forbidden(&headers));
    }
    match native_read_marker::mark_read(&mut db, actor.user.id, room, input.message_id).await? {
        ReadMarker::Acknowledged => {
            db.commit().await?;
            Ok(Json(MutationResult { ok: true }))
        }
        ReadMarker::RoomDenied => Err(forbidden(&headers)),
        ReadMarker::MessageNotFound => Err(ApiError::new(
            StatusCode::NOT_FOUND,
            localized(
                &headers,
                [
                    "Resource not found.",
                    "Ressource introuvable.",
                    "找不到资源。",
                ],
            ),
        )),
    }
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
mod tests;
