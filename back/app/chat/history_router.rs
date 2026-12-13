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

use super::message_router::lock_chat_grant;
use crate::{
    app::{
        agent::dialogue::lock_human_dialogue_for_role,
        conversation::deep_control::forkable_replies,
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

pub(crate) fn coexist_routes() -> Router<AppState> {
    let routes = panel_routes()
        .merge(topics::routes())
        .route("/api/chat/rooms/{room_id}/messages", get(messages::read::<true>))
        .route("/api/chat/rooms/{room_id}", get(read_room));
    #[cfg(target_os = "linux")]
    let routes = routes.merge(files::rename_routes()).merge(previews::list_routes());
    routes
}

pub(crate) fn panel_routes() -> Router<AppState> {
    Router::new()
        .route("/api/chat/rooms/{room_id}/work", get(panels::work))
        .route("/api/chat/rooms/{room_id}/processes", get(panels::processes))
        .route("/api/chat/rooms/{room_id}/documents", get(panels::documents).post(panels::create_document))
}

pub(crate) fn routes() -> Router<AppState> {
    let routes = Router::new()
        .merge(super::interaction_router::routes())
        .merge(topics::routes())
        .merge(panel_routes())
        .route("/api/chat/rooms/{room_id}", get(read_room))
        .route("/api/chat/rooms/{room_id}/messages", get(messages::read::<false>))
        .merge(super::preference_router::profile_routes());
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
    global: bool,
) -> Result<i32, ApiError> {
    match viewer {
        Some(agent) => managed_room(db, room, actor, agent, global).await?,
        None => native_history::membership(db, room, actor.user.id).await?.map(|member| member.agent_id),
    }
    .ok_or_else(|| forbidden(headers))
}

// Keep PostgreSQL serialization failures visible to the snapshot retry loop.
async fn managed_room(
    db: &mut Transaction<'_, Postgres>,
    room: Uuid,
    actor: &Actor,
    agent: i32,
    global: bool,
) -> Result<Option<i32>, sqlx::Error> {
    if lock_chat_grant(db, actor, "CHAT_IMPERSONATE").await?.is_none() {
        return Ok(None);
    }
    native_history::managed_viewer_room(db, room, agent, actor.user.id, global).await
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
    authorize::require_any(&state.pool, actor, headers, &[ACCESS]).await?;
    if agent_id.is_some_and(|id| id < 1) {
        return Err(invalid_filters(headers));
    }
    retry_room_read(|| async {
        let mut db = state.pool.begin().await?;
        // Count, page, and permissions describe one journal snapshot.
        sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ")
            .execute(&mut *db)
            .await?;
        if lock_chat_grant(&mut db, actor, ACCESS).await?.is_none() {
            return Err(RoomReadError::Api(forbidden(headers)));
        }
        if let Some(agent) = agent_id {
            let global = authorize::lock_any(
                &mut db, actor.user.id, actor.role_id, &["AGENT_MANAGE_ALL"],
            ).await?;
            managed_room(&mut db, room_id, actor, agent, global)
                .await?
                .ok_or_else(|| RoomReadError::Api(forbidden(headers)))?;
        }
        let membership = native_history::chat_membership(&mut db, room_id, actor.user.id, agent_id)
            .await?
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
