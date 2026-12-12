use super::*;
use crate::app::{messenger::native_history::topics, topic};
use axum::{extract::{RawQuery, rejection::JsonRejection}, routing::patch};
use crate::core::user::LocalizedAccount;
use serde_json::{Value, json};

const EDIT: &str = "TOPIC_EDIT";

pub(super) fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/chat/rooms/{room_id}/topic", patch(change_default))
        .route(
            "/api/chat/rooms/{room_id}/messages/{message_id}/topic",
            patch(reassign),
        )
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct DefaultTopic {
    topic_id: Option<Uuid>,
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Scope {
    #[default]
    Message,
    FollowingSameTopic,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct MessageTopic {
    topic_id: Uuid,
    #[serde(default)]
    scope: Scope,
}

async fn authorized(
    state: &AppState,
    actor: &Actor,
    headers: &HeaderMap,
) -> Result<Transaction<'static, Postgres>, ApiError> {
    authorize::require_any(&state.pool, actor, headers, &[EDIT]).await?;
    let mut db = state.pool.begin().await?;
    if lock_chat_grant(&mut db, actor, EDIT).await?.is_none() {
        return Err(forbidden(headers));
    }
    Ok(db)
}

async fn validate(db: &mut Transaction<'_, Postgres>, topic: Uuid) -> Result<(), ApiError> {
    if !topic::lock_existing(db, topic).await? {
        return Err(ApiError::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            "Topic not found.",
        ));
    }
    Ok(())
}

async fn change_default(
    State(state): State<AppState>,
    LocalizedAccount(actor, headers): LocalizedAccount,
    Path(room): Path<String>,
    RawQuery(query): RawQuery,
    input: Result<Json<DefaultTopic>, JsonRejection>,
) -> Result<Json<Room>, ApiError> {
    let mut db = authorized(&state, &actor, &headers).await?;
    let room = room.parse::<Uuid>().map_err(|_| invalid_filters(&headers))?;
    let Json(input) = input.map_err(|_| invalid_filters(&headers))?;
    topics::lock_room(&mut db, room).await?;
    let delegated = super::super::preference_router::authorize_viewer_query(
        &mut db, &actor, &headers, room, query.as_deref(),
    ).await?;
    let member = native_history::chat_membership(&mut db, room, actor.user.id, None).await?;
    if member.is_none() && !delegated {
        return Err(forbidden(&headers));
    }
    if let Some(topic) = input.topic_id {
        validate(&mut db, topic).await?;
    }
    let member = member.ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, "Resource not found."))?;
    let member = topics::change_default(&mut db, member, input.topic_id).await?;
    let dialogue =
        lock_human_dialogue_for_role(&mut db, member.agent_id, actor.user.id, actor.role_id)
            .await?;
    let result = native_history::chat_room(&mut db, member, dialogue, &actor).await?;
    db.commit().await?;
    Ok(Json(result))
}

async fn reassign(
    State(state): State<AppState>,
    LocalizedAccount(actor, headers): LocalizedAccount,
    Path((room, message)): Path<(String, String)>,
    RawQuery(query): RawQuery,
    input: Result<Json<MessageTopic>, JsonRejection>,
) -> Result<Json<Value>, ApiError> {
    let mut db = authorized(&state, &actor, &headers).await?;
    let invalid = || invalid_filters(&headers);
    let room = room.parse::<Uuid>().map_err(|_| invalid())?;
    let message = message.parse::<Uuid>().map_err(|_| invalid())?;
    // Unlike room preferences this route declares a typed, positive agent_id.
    // Only that parameter is part of the topic contract.
    let viewer = url::form_urlencoded::parse(query.as_deref().unwrap_or_default().as_bytes())
        .filter(|(name, _)| name == "agent_id")
        .last()
        .map(|(_, raw)| raw.trim().parse::<i32>().ok().filter(|id| *id > 0).ok_or_else(invalid))
        .transpose()?;
    if let Some(viewer) = viewer {
        let global = authorize::lock_any(&mut db, actor.user.id, actor.role_id, &["AGENT_MANAGE_ALL"])
            .await?;
        room_agent(&mut db, room, &actor, &headers, Some(viewer), global).await?;
    } else if native_history::chat_membership(&mut db, room, actor.user.id, None).await?.is_none() {
        return Err(forbidden(&headers));
    }
    let Json(input) = input.map_err(|_| invalid_filters(&headers))?;
    validate(&mut db, input.topic_id).await?;
    let updated = topics::reassign(
        &mut db,
        room,
        message,
        input.topic_id,
        matches!(input.scope, Scope::FollowingSameTopic),
        actor.user.id,
    )
    .await?
    .ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, "Resource not found."))?;
    db.commit().await?;
    Ok(Json(json!({"updated_messages":updated})))
}

#[cfg(test)]
mod tests;
