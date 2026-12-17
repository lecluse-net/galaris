//! HTTP controls for native text Deep on the existing Chat room routes.

use axum::{
    Json, Router,
    extract::{Path, Query, State, rejection::QueryRejection},
    http::{HeaderMap, StatusCode},
    routing::{get, post},
};
use serde::Deserialize;
use sqlx::{Postgres, Transaction};
use uuid::Uuid;

use crate::{
    app::{
        agent::dialogue::lock_human_dialogue_for_role,
        conversation::deep_control::{self, DeepEvent, DeepRoom, ForkError, Stop},
        harness::contracts::InferenceError,
        messenger::{
            native_history::{self, Room},
            native_input::{Target, channel_enabled, lock_target, target_enabled},
        },
    },
    core::{
        authorize,
        http::{ApiError, AppState},
        user::Actor,
    },
};

use super::message_router::lock_chat_grant;

const ACCESS: &str = "CHAT_ACCESS";
const SEND: &str = "CHAT_SEND";
const MANAGE: &str = "CHAT_MANAGE";

pub(crate) fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/chat/rooms/{room_id}/deep", get(room))
        .route(
            "/api/chat/rooms/{room_id}/deep/{submission_id}/events",
            get(events),
        )
        .route(
            "/api/chat/rooms/{room_id}/deep/{submission_id}/stop",
            post(stop),
        )
        .route(
            "/api/chat/rooms/{room_id}/deep/{submission_id}/fork",
            post(fork),
        )
}

#[derive(Deserialize)]
struct EventQuery {
    after: Option<i64>,
    limit: Option<i64>,
}

impl EventQuery {
    fn validate(self) -> Result<(i64, i64), ApiError> {
        let after = self.after.unwrap_or(0);
        let limit = self.limit.unwrap_or(100);
        (after >= 0 && (1..=500).contains(&limit))
            .then_some((after, limit))
            .ok_or_else(invalid_query)
    }
}

async fn room(
    State(state): State<AppState>,
    actor: Actor,
    Path(room_id): Path<Uuid>,
    headers: HeaderMap,
) -> Result<Json<DeepRoom>, ApiError> {
    let (mut db, target) = authorize_room(&state, &actor, &headers, room_id, ACCESS).await?;
    let allow_steer = lock_chat_grant(&mut db, &actor, SEND).await?.is_some()
        && channel_enabled(&mut db).await?
        && target_enabled(&mut db, &target).await?;
    let result = deep_control::room(
        &mut db,
        room_id,
        actor.user.id,
        allow_steer,
        state.encryption.as_deref(),
    )
    .await
    .map_err(deep_operation_error)?;
    db.commit().await?;
    Ok(Json(result))
}

async fn events(
    State(state): State<AppState>,
    actor: Actor,
    Path((room_id, submission_id)): Path<(Uuid, Uuid)>,
    headers: HeaderMap,
    query: Result<Query<EventQuery>, QueryRejection>,
) -> Result<Json<Vec<DeepEvent>>, ApiError> {
    let (mut db, _) = authorize_room(&state, &actor, &headers, room_id, ACCESS).await?;
    let Query(query) = query.map_err(|_| invalid_query())?;
    let (after, limit) = query.validate()?;
    let events = deep_control::events(&mut db, room_id, submission_id, after, limit)
        .await?
        .ok_or_else(not_found)?;
    db.commit().await?;
    Ok(Json(events))
}

async fn stop(
    State(state): State<AppState>,
    actor: Actor,
    Path((room_id, submission_id)): Path<(Uuid, Uuid)>,
    headers: HeaderMap,
) -> Result<StatusCode, ApiError> {
    let (mut db, _) = authorize_room(&state, &actor, &headers, room_id, SEND).await?;
    if !channel_enabled(&mut db).await? {
        return Err(ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "Chat is disabled.",
        ));
    }
    match deep_control::stop(&mut db, room_id, submission_id, state.encryption.as_deref())
        .await
        .map_err(deep_operation_error)?
    {
        Stop::Accepted => {
            crate::core::events::Fact::ChatDeepStopRequested.commit(db).await?;
            Ok(StatusCode::NO_CONTENT)
        }
        Stop::NotFound => Err(not_found()),
        Stop::Unsupported => Err(ApiError::new(
            StatusCode::CONFLICT,
            "This Deep submission requires a Chat capability unavailable in the Rust backend.",
        )),
    }
}

async fn fork(
    State(state): State<AppState>,
    actor: Actor,
    Path((room_id, submission_id)): Path<(Uuid, Uuid)>,
    headers: HeaderMap,
) -> Result<(StatusCode, Json<Room>), ApiError> {
    let (mut db, target) = authorize_room(&state, &actor, &headers, room_id, MANAGE).await?;
    if !channel_enabled(&mut db).await? {
        return Err(ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "Chat is disabled.",
        ));
    }
    if !target_enabled(&mut db, &target).await? {
        return Err(not_found());
    }
    let branch = deep_control::fork_text(
        &mut db,
        &target,
        submission_id,
        actor.role_id,
        state.encryption.as_deref(),
    )
    .await
    .map_err(fork_rejection)?;
    let member = native_history::membership(&mut db, branch, actor.user.id)
        .await?
        .ok_or_else(ApiError::internal)?;
    let room = native_history::room(&mut db, member, true).await?;
    crate::core::events::Fact::ChatDeepForked.commit(db).await?;
    Ok((StatusCode::CREATED, Json(room)))
}

async fn authorize_room(
    state: &AppState,
    actor: &Actor,
    headers: &HeaderMap,
    room_id: Uuid,
    privilege: &str,
) -> Result<(Transaction<'static, Postgres>, Target), ApiError> {
    authorize::require_any(&state.pool, actor, headers, &[privilege]).await?;
    let mut db = state.pool.begin().await?;
    let target = lock_target(&mut db, room_id, actor.user.id)
        .await
        .map_err(|_| ApiError::internal())?
        .ok_or_else(denied)?;
    if lock_chat_grant(&mut db, actor, privilege).await?.is_none()
        || !lock_human_dialogue_for_role(&mut db, target.agent_id, target.requester, actor.role_id)
            .await?
    {
        return Err(denied());
    }
    Ok((db, target))
}

fn fork_rejection(error: ForkError) -> ApiError {
    match error {
        ForkError::NotFound => not_found(),
        ForkError::Forbidden => denied(),
        ForkError::CheckoutUnavailable => ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "The authorized checkout is unavailable.",
        ),
        ForkError::Unsupported => ApiError::new(
            StatusCode::CONFLICT,
            "This Deep history requires a Chat capability unavailable in the Rust backend.",
        ),
        ForkError::HistoryStorage => ApiError::internal(),
        ForkError::Storage(error) => error.into(),
    }
}

fn denied() -> ApiError {
    ApiError::new(StatusCode::FORBIDDEN, "Chat room access denied.")
}

fn not_found() -> ApiError {
    ApiError::new(StatusCode::NOT_FOUND, "Resource not found.")
}

fn invalid_query() -> ApiError {
    ApiError::new(
        StatusCode::UNPROCESSABLE_ENTITY,
        "Invalid Deep event cursor or limit.",
    )
}

fn deep_operation_error(error: InferenceError) -> ApiError {
    tracing::warn!(%error, "Native Deep room operation failed");
    ApiError::internal()
}

#[cfg(test)]
mod fork_tests;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod waiting_tests;
