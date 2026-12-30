//! HTTP controls for native text Deep on the existing Chat room routes.

use axum::{
    Json, Router,
    body::Body,
    response::{IntoResponse, Response},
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
        conversation::deep_control::{self, DeepEvent, DeepRoom, Stop},
        harness::contracts::InferenceError,
        messenger::native_input::{Target, channel_enabled, lock_target, target_enabled},
    },
    core::{
        authorize,
        http::{ApiError, AppState},
        user::Actor,
    },
};


const ACCESS: &str = "CHAT_ACCESS";
const SEND: &str = "CHAT_SEND";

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
        (after >= 0 && limit > 0)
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
    let allow_steer = authorize::lock_grant_language(&mut db, &actor, &[SEND]).await?.is_some()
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
) -> Result<Response, ApiError> {
    let (mut db, _) = authorize_room(&state, &actor, &headers, room_id, ACCESS).await?;
    let Query(query) = query.map_err(|_| invalid_query())?;
    let (mut after, limit) = query.validate()?;
    let follow = headers.get("accept").is_some_and(|v| v == "application/x-ndjson");
    let mut updates = if follow {
        deep_control::live_updates(&mut db, room_id, submission_id).await?
    } else {
        None
    };
    let viewer = state.encryption.as_deref().map(|key| (actor.user.id, key));
    let events = deep_control::events(&mut db, room_id, submission_id, after, limit, viewer)
        .await?
        .ok_or_else(not_found)?;
    db.commit().await?;
    if !follow {
        return Ok(([("cache-control", "private, no-store")], Json(events)).into_response());
    }
    // Subscribe before reading each page. Never hold the room lock or a
    // database connection while the browser or the model is idle.
    let body = async_stream::stream! {
        let mut page: Vec<DeepEvent> = events;
        loop {
            let full = page.len() == limit as usize;
            if let Some(last) = page.last() {
                after = i64::from(last.sequence);
                let Ok(mut line) = serde_json::to_vec(&page) else { break };
                line.push(b'\n');
                yield Ok::<_, std::convert::Infallible>(line);
            }
            if !full {
                let Some(rx) = updates.as_mut() else { break };
                // Recheck live authority after a quiet interval, even if a notification was lost.
                if matches!(tokio::time::timeout(std::time::Duration::from_secs(30), rx.changed()).await, Ok(Err(_))) {
                    break;
                }
            }
            let Ok((mut db, _)) = authorize_room(&state, &actor, &headers, room_id, ACCESS).await else { break };
            let Ok(next) = deep_control::live_updates(&mut db, room_id, submission_id).await else { break };
            updates = next;
            let viewer = state.encryption.as_deref().map(|key| (actor.user.id, key));
            let Ok(Some(next)) = deep_control::events(&mut db, room_id, submission_id, after, limit, viewer).await else { break };
            if db.commit().await.is_err() { break; }
            page = next;
        }
    };
    Ok(([
        ("content-type", "application/x-ndjson"),
        ("cache-control", "private, no-store"),
        ("x-accel-buffering", "no"),
    ], Body::from_stream(body)).into_response())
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

async fn authorize_room(
    state: &AppState,
    actor: &Actor,
    headers: &HeaderMap,
    room_id: Uuid,
    privilege: &str,
) -> Result<(Transaction<'static, Postgres>, Target), ApiError> {
    authorize::require_any(&state.pool, actor, headers, &[privilege]).await?;
    let mut db = state.pool.begin().await?;
    // Chat answers pin the account before the room. A concurrent read
    // must not hold that room while it waits for the same account.
    if authorize::lock_grant_language(&mut db, actor, &[privilege])
        .await?
        .is_none()
    {
        return Err(denied());
    }
    let target = lock_target(&mut db, room_id, actor.user.id)
        .await
        .map_err(|_| ApiError::internal())?
        .ok_or_else(denied)?;
    if !lock_human_dialogue_for_role(&mut db, target.agent_id, target.requester, actor.role_id)
        .await?
    {
        return Err(denied());
    }
    Ok((db, target))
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
#[path = "tests/deep_router/mod.rs"]
mod tests;
#[cfg(test)]
#[path = "tests/deep_router/waiting_tests.rs"]
mod waiting_tests;
