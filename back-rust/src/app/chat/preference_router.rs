//! Personal Chat room notifications and presentation preferences.

use axum::{
    Json, Router,
    extract::{Path, State, rejection::JsonRejection},
    http::{HeaderMap, StatusCode},
    routing::{patch, post},
};
use serde::{Deserialize, Serialize};
use sqlx::{Postgres, Transaction};
use uuid::Uuid;

use super::message_router::lock_chat_grant;
use crate::{
    app::{
        agent::dialogue::lock_human_dialogue_for_role,
        messenger::{
            native_history::{self, Room},
            native_preferences::{self, Change},
        },
    },
    core::{
        authorize,
        http::{ApiError, AppState, localized},
        user::Actor,
    },
};

const ACCESS: &str = "CHAT_ACCESS";
type Tx = Transaction<'static, Postgres>;

pub(super) fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/chat/rooms/{room_id}", patch(presentation))
        .route("/api/chat/rooms/{room_id}/mute", post(mute))
        .route("/api/chat/rooms/{room_id}/archive", patch(archive))
}

#[derive(Deserialize)]
struct Mute {
    muted: bool,
}

#[derive(Deserialize)]
struct Archive {
    archived: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Presentation {
    label: String,
    show_last_message: bool,
}

#[derive(Serialize)]
struct Mutation {
    ok: bool,
}

async fn mute(
    State(state): State<AppState>,
    actor: Actor,
    Path(room): Path<Uuid>,
    headers: HeaderMap,
    input: Result<Json<Mute>, JsonRejection>,
) -> Result<Json<Mutation>, ApiError> {
    let mut db = authorized(&state, &actor, &headers).await?;
    let Json(input) = input.map_err(|_| invalid(&headers))?;
    change(&mut db, &actor, &headers, room, Change::Mute(input.muted)).await?;
    db.commit().await?;
    Ok(Json(Mutation { ok: true }))
}

async fn archive(
    State(state): State<AppState>,
    actor: Actor,
    Path(room): Path<Uuid>,
    headers: HeaderMap,
    input: Result<Json<Archive>, JsonRejection>,
) -> Result<Json<Room>, ApiError> {
    let mut db = authorized(&state, &actor, &headers).await?;
    let Json(input) = input.map_err(|_| invalid(&headers))?;
    change(
        &mut db,
        &actor,
        &headers,
        room,
        Change::Archive(input.archived),
    )
    .await?;
    projection(db, &actor, &headers, room).await
}

async fn presentation(
    State(state): State<AppState>,
    actor: Actor,
    Path(room): Path<Uuid>,
    headers: HeaderMap,
    input: Result<Json<Presentation>, JsonRejection>,
) -> Result<Json<Room>, ApiError> {
    let mut db = authorized(&state, &actor, &headers).await?;
    let Json(input) = input.map_err(|_| invalid(&headers))?;
    let label = input.label.trim();
    if label.is_empty() || label.chars().count() > 500 || label.contains('\0') {
        return Err(invalid(&headers));
    }
    change(
        &mut db,
        &actor,
        &headers,
        room,
        Change::Presentation {
            label,
            show_last_message: input.show_last_message,
        },
    )
    .await?;
    projection(db, &actor, &headers, room).await
}

async fn authorized(state: &AppState, actor: &Actor, headers: &HeaderMap) -> Result<Tx, ApiError> {
    authorize::require_any(&state.pool, actor, headers, &[ACCESS]).await?;
    let mut db = state.pool.begin().await?;
    if lock_chat_grant(&mut db, actor, ACCESS).await?.is_none() {
        return Err(forbidden(headers));
    }
    Ok(db)
}

async fn change(
    db: &mut Tx,
    actor: &Actor,
    headers: &HeaderMap,
    room: Uuid,
    change: Change<'_>,
) -> Result<(), ApiError> {
    if !native_preferences::update(db, room, actor.user.id, change).await? {
        return Err(forbidden(headers));
    }
    Ok(())
}

async fn projection(
    mut db: Tx,
    actor: &Actor,
    headers: &HeaderMap,
    room: Uuid,
) -> Result<Json<Room>, ApiError> {
    let membership = native_history::membership(&mut db, room, actor.user.id)
        .await?
        .ok_or_else(|| forbidden(headers))?;
    let dialogue =
        lock_human_dialogue_for_role(&mut db, membership.agent_id, actor.user.id, actor.role_id)
            .await?;
    let result = native_history::room(&mut db, membership, dialogue).await?;
    db.commit().await?;
    Ok(Json(result))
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

fn invalid(headers: &HeaderMap) -> ApiError {
    ApiError::new(
        StatusCode::UNPROCESSABLE_ENTITY,
        localized(
            headers,
            [
                "Invalid Chat room preferences.",
                "Préférences de conversation invalides.",
                "聊天偏好无效。",
            ],
        ),
    )
}

#[cfg(test)]
mod tests;
