//! The existing REST reads for personal Chat rooms and message history.

use axum::{
    Json, Router,
    extract::{Path, Query, State},
    http::{HeaderMap, StatusCode},
    routing::get,
};
use futures_util::future::BoxFuture;
use serde::Deserialize;
use sqlx::{Postgres, Transaction};
use uuid::Uuid;

use super::access::{self, managed_room};
use crate::{
    app::{
        agent::dialogue::lock_human_dialogue_for_role,
        messenger::native_history::{self, Membership, MessagePage, Room},
    },
    core::{
        authorize,
        http::{ApiError, AppState, localized},
        user::Actor,
    },
};

const ACCESS: &str = "CHAT_ACCESS";

mod panels;
mod messages;
mod topics;
#[cfg(target_os = "linux")]
mod previews;
#[cfg(target_os = "linux")]
mod files;

pub(crate) fn panel_routes() -> Router<AppState> {
    Router::new()
        .route("/api/chat/rooms/{room_id}/work", get(panels::work))
        .route("/api/chat/rooms/{room_id}/processes", get(panels::processes))
        .route("/api/chat/rooms/{room_id}/documents", get(panels::documents).post(panels::create_document))
}

pub(crate) fn routes() -> Router<AppState> {
    history_routes()
        .merge(super::interaction_router::routes())
        .merge(super::preference_router::profile_routes())
}

pub(super) fn history_routes() -> Router<AppState> {
    let routes = topics::routes()
        .merge(panel_routes())
        .route("/api/chat/rooms/{room_id}", get(read_room))
        .route("/api/chat/rooms/{room_id}/messages", get(messages::read));
    #[cfg(target_os = "linux")]
    let routes = routes.merge(files::routes()).merge(previews::routes());
    routes
}

pub(super) async fn room_agent(
    db: &mut Transaction<'_, Postgres>,
    room: Uuid,
    actor: &Actor,
    headers: &HeaderMap,
    viewer: Option<i32>,
) -> Result<i32, ApiError> {
    match viewer {
        Some(agent) => managed_room(db, room, actor, agent).await?.map(|(id, _)| id),
        None => native_history::membership(db, room, actor.user.id).await?.map(|member| member.agent_id),
    }
    .ok_or_else(|| forbidden(headers))
}

#[derive(Default, Deserialize)]
struct RoomQuery {
    agent_id: Option<i32>,
    document_id: Option<Uuid>,
    object_uri: Option<String>,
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

fn invalid_filters(headers: &HeaderMap) -> ApiError {
    ApiError::new(
        StatusCode::UNPROCESSABLE_ENTITY,
        localized(
            headers,
            [
                "Invalid Chat history filters.",
                "Filtres d’historique de Chat invalides.",
                "聊天记录筛选条件无效。",
            ],
        ),
    )
}

pub(super) enum RoomReadError {
    Database(sqlx::Error),
    Api(ApiError),
}

impl From<sqlx::Error> for RoomReadError {
    fn from(error: sqlx::Error) -> Self {
        Self::Database(error)
    }
}

pub(super) async fn read_room_snapshot<T>(
    state: &AppState,
    actor: &Actor,
    headers: &HeaderMap,
    room_id: Uuid,
    agent_id: Option<i32>,
    read: impl for<'a> Fn(
        &'a mut Transaction<'static, Postgres>,
        Membership,
        &'a Actor,
        &'a HeaderMap,
    ) -> BoxFuture<'a, Result<T, RoomReadError>>,
) -> Result<T, ApiError> {
    read_snapshot(state, actor, headers, room_id, agent_id, Snapshot::Room, read).await
}

enum Snapshot {
    Room,
    Messages,
}

async fn read_snapshot<T>(
    state: &AppState,
    actor: &Actor,
    headers: &HeaderMap,
    room_id: Uuid,
    agent_id: Option<i32>,
    snapshot: Snapshot,
    read: impl for<'a> Fn(
        &'a mut Transaction<'static, Postgres>,
        Membership,
        &'a Actor,
        &'a HeaderMap,
    ) -> BoxFuture<'a, Result<T, RoomReadError>>,
) -> Result<T, ApiError> {
    if agent_id.is_some_and(|id| id < 1) {
        authorize::require_any(&state.pool, actor, headers, &[ACCESS]).await?;
        return Err(invalid_filters(headers));
    }
    retry_room_read(|| async {
        // Count, page, and permissions describe one journal snapshot.
        let mut db = super::recipients_router::lock_snapshot(state, actor, headers, &[ACCESS]).await?;
        if let Some(agent) = agent_id {
            managed_room(&mut db, room_id, actor, agent)
                .await?
                .ok_or_else(|| RoomReadError::Api(forbidden(headers)))?;
        }
        let membership = if matches!(snapshot, Snapshot::Messages) && agent_id.is_none() {
            native_history::message_membership(&mut db, room_id, actor.user.id).await?
        } else {
            native_history::chat_membership(&mut db, room_id, actor.user.id, agent_id).await?
        }
        .ok_or_else(|| RoomReadError::Api(forbidden(headers)))?;
        let projection = read(&mut db, membership, actor, headers).await?;
        db.commit().await?;
        Ok(projection)
    })
    .await
}

/// Retry an entire read with fresh authorization locks and a new snapshot.
pub(super) async fn retry_room_read<T, F: Future<Output = Result<T, RoomReadError>>>(
    read: impl Fn() -> F,
) -> Result<T, ApiError> {
    let mut retries = 2;
    loop {
        match read().await {
            Ok(projection) => return Ok(projection),
            Err(RoomReadError::Api(error)) => return Err(error),
            Err(RoomReadError::Database(error)) => {
                // A concurrent writer may replace a row before PostgreSQL grants
                // the membership or authorization lock. Start with a new snapshot.
                let retry = error
                    .as_database_error()
                    .and_then(|database| database.code())
                    .as_deref()
                    == Some("40001");
                if !retry || retries == 0 {
                    return Err(error.into());
                }
                retries -= 1;
            }
        }
    }
}

#[cfg(test)]
#[path = "tests/history_router/mod.rs"]
pub(in crate::app::chat) mod tests;

async fn read_room(
    State(state): State<AppState>,
    crate::core::user::LocalizedAccount(actor, headers): crate::core::user::LocalizedAccount,
    Path(room_id): Path<Uuid>,
    query: Result<Query<RoomQuery>, axum::extract::rejection::QueryRejection>,
) -> Result<Json<Room>, ApiError> {
    let Query(query) = query.map_err(|_| invalid_filters(&headers))?;
    read_room_snapshot(
        &state,
        &actor,
        &headers,
        room_id,
        query.agent_id,
        |db, membership, actor, _| {
            let object_uri = query.object_uri.clone();
            Box::pin(async move {
                if let Some(readers) = super::context::readers(db, actor, object_uri.as_deref(), query.document_id)
                    .await.map_err(RoomReadError::Api)? {
                    if !readers.contains(&membership.agent_id) {
                        return Err(RoomReadError::Api(ApiError::new(
                            StatusCode::FORBIDDEN,
                            "Conversation access denied.",
                        )));
                    }
                }
                let dialogue = lock_human_dialogue_for_role(
                    db, membership.agent_id, actor.user.id, actor.role_id,
                )
                .await?;
                Ok(Json(native_history::chat_room(db, membership, dialogue, actor).await?))
            })
        },
    )
    .await
}
