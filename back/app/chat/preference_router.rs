//! Personal Chat room notifications and presentation preferences.

use axum::{
    Json, Router,
    extract::{Path, RawQuery, State, rejection::JsonRejection},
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
        events::{self, Fact},
        http::{ApiError, AppState, localized},
        user::{Actor, LocalizedAccount},
    },
};

mod documents;
mod emojis;
mod identities;
mod viewer;
pub(super) use viewer::authorize_viewer_query;

const ACCESS: &str = "CHAT_ACCESS";
type Tx = Transaction<'static, Postgres>;

pub(super) fn profile_routes() -> Router<AppState> {
    Router::new()
        .merge(emojis::routes())
        .merge(identities::profile_routes())
        .merge(identities::mutation_routes())
        .merge(documents::routes())
        .route("/api/chat/rooms/{room_id}/mute", post(mute))
        .route("/api/chat/rooms/{room_id}", patch(presentation))
        .route("/api/chat/rooms/{room_id}/archive", patch(archive))
}

#[derive(Deserialize)]
struct Mute {
    muted: serde_json::Value,
}

// The three Python preference schemas accept Pydantic's non-strict booleans.
pub(super) fn boolean(value: serde_json::Value, field: &'static str) -> Result<bool, ApiError> {
    use serde_json::Value;
    match value {
        Value::Bool(value) => return Ok(value),
        Value::Number(number) => match number.as_f64() {
            Some(1.0) => return Ok(true),
            Some(0.0) => return Ok(false),
            _ => {}
        },
        Value::String(value) => match value.to_ascii_lowercase().as_str() {
            "1" | "true" | "t" | "on" | "y" | "yes" => return Ok(true),
            "0" | "false" | "f" | "off" | "n" | "no" => return Ok(false),
            _ => {}
        },
        _ => {}
    }
    Err(ApiError::body_validation(
        field,
        "bool_parsing",
        "Input should be a valid boolean, unable to interpret input",
    ))
}

#[derive(Deserialize)]
struct Archive {
    archived: serde_json::Value,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Presentation {
    label: String,
    show_last_message: serde_json::Value,
}

#[derive(Serialize)]
struct Mutation {
    ok: bool,
}

async fn mute(
    State(state): State<AppState>,
    LocalizedAccount(actor, headers): LocalizedAccount,
    Path(room): Path<String>,
    RawQuery(query): RawQuery,
    input: Result<Json<Mute>, JsonRejection>,
) -> Result<Json<Mutation>, ApiError> {
    let mut db = authorized(&state, &actor, &headers).await?;
    let room = room.parse::<Uuid>().map_err(|_| invalid(&headers))?;
    let Json(input) = input.map_err(|_| invalid(&headers))?;
    let muted = boolean(input.muted, "muted")?;
    let facts = change(
        &mut db,
        &actor,
        &headers,
        room,
        query.as_deref(),
        Change::Mute(muted),
    )
    .await?;
    events::commit(db, facts).await?;
    Ok(Json(Mutation { ok: true }))
}

async fn archive(
    State(state): State<AppState>,
    LocalizedAccount(actor, headers): LocalizedAccount,
    Path(room): Path<String>,
    RawQuery(query): RawQuery,
    input: Result<Json<Archive>, JsonRejection>,
) -> Result<Json<Room>, ApiError> {
    let mut db = authorized(&state, &actor, &headers).await?;
    let room = room.parse::<Uuid>().map_err(|_| invalid(&headers))?;
    let Json(input) = input.map_err(|_| invalid(&headers))?;
    let facts = change(
        &mut db,
        &actor,
        &headers,
        room,
        query.as_deref(),
        Change::Archive(boolean(input.archived, "archived")?),
    )
    .await?;
    projection(db, &actor, &headers, room, facts).await
}

async fn presentation(
    State(state): State<AppState>,
    LocalizedAccount(actor, headers): LocalizedAccount,
    Path(room): Path<String>,
    RawQuery(query): RawQuery,
    input: Result<Json<Presentation>, JsonRejection>,
) -> Result<Json<Room>, ApiError> {
    let mut db = authorized(&state, &actor, &headers).await?;
    let room = room.parse::<Uuid>().map_err(|_| invalid(&headers))?;
    let Json(input) = input.map_err(|_| invalid(&headers))?;
    let label = input.label.trim();
    if label.is_empty() || label.chars().count() > 500 || label.contains('\0') {
        return Err(invalid(&headers));
    }
    let facts = change(
        &mut db,
        &actor,
        &headers,
        room,
        query.as_deref(),
        Change::Presentation {
            label,
            show_last_message: boolean(input.show_last_message, "show_last_message")?,
        },
    )
    .await?;
    projection(db, &actor, &headers, room, facts).await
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
    query: Option<&str>,
    change: Change<'_>,
) -> Result<Vec<Fact>, ApiError> {
    let delegated = authorize_viewer_query(db, actor, headers, room, query).await?;
    native_preferences::update(db, room, actor.user.id, change).await?.ok_or_else(|| {
        if delegated {
            ApiError::new(StatusCode::NOT_FOUND, "Resource not found.")
        } else {
            forbidden(headers)
        }
    })
}

async fn projection(
    mut db: Tx,
    actor: &Actor,
    headers: &HeaderMap,
    room: Uuid,
    facts: Vec<Fact>,
) -> Result<Json<Room>, ApiError> {
    let membership = native_history::chat_membership(&mut db, room, actor.user.id, None)
        .await?
        .ok_or_else(|| forbidden(headers))?;
    let dialogue =
        lock_human_dialogue_for_role(&mut db, membership.agent_id, actor.user.id, actor.role_id)
            .await?;
    let result = native_history::chat_room(&mut db, membership, dialogue, actor).await?;
    events::commit(db, facts).await?;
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
