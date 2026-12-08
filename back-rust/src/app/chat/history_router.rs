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

pub(crate) fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/chat/rooms/{room_id}", get(read_room))
        .route("/api/chat/rooms/{room_id}/messages", get(read_messages))
        .merge(super::preference_router::routes())
}

#[derive(Default, Deserialize)]
struct RoomQuery {
    agent_id: Option<i32>,
    document_id: Option<Uuid>,
}

#[derive(Deserialize)]
#[serde(default)]
struct MessageQuery {
    page: i64,
    page_size: i64,
    agent_id: Option<i32>,
    history_cursor: Option<String>,
}

impl Default for MessageQuery {
    fn default() -> Self {
        Self {
            page: 1,
            page_size: 50,
            agent_id: None,
            history_cursor: None,
        }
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
    if let Some(agent_id) = agent_id {
        if agent_id < 1 {
            return Err(invalid_filters(headers));
        }
        // Impersonation requires its own live management and room scope.
        return Err(forbidden(headers));
    }
    let mut retries = 2;
    loop {
        let result = async {
            let mut db = state.pool.begin().await?;
            // Count, page, and permissions describe one journal snapshot.
            sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ")
                .execute(&mut *db)
                .await?;
            let membership = native_history::membership(&mut db, room_id, actor.user.id)
                .await?
                .ok_or_else(|| RoomReadError::Api(forbidden(headers)))?;
            if lock_chat_grant(&mut db, actor, ACCESS).await?.is_none() {
                return Err(RoomReadError::Api(forbidden(headers)));
            }
            let projection = read(&mut db, membership, actor, headers).await?;
            db.commit().await?;
            Ok(projection)
        }
        .await;
        match result {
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

async fn read_messages(
    State(state): State<AppState>,
    actor: Actor,
    Path(room_id): Path<Uuid>,
    headers: HeaderMap,
    Query(query): Query<MessageQuery>,
) -> Result<Json<MessagePage>, ApiError> {
    let invalid = query.page < 1
        || !(1..=500).contains(&query.page_size)
        || query
            .history_cursor
            .as_ref()
            .is_some_and(|cursor| cursor.chars().count() > 512);
    read_room_snapshot(
        &state,
        &actor,
        &headers,
        room_id,
        query.agent_id,
        |db, membership, actor, headers| {
            Box::pin(async move {
                if invalid {
                    return Err(RoomReadError::Api(invalid_filters(headers)));
                }
                let mut page = native_history::list(
                    db,
                    &membership,
                    actor.user.avatar_url.as_deref(),
                    query.page,
                    query.page_size,
                )
                .await?;
                let candidates = page.deep_submission_ids();
                if !candidates.is_empty()
                    && lock_human_dialogue_for_role(
                        db,
                        membership.agent_id,
                        actor.user.id,
                        actor.role_id,
                    )
                    .await?
                {
                    let forkable =
                        forkable_replies(db, room_id, actor.user.id, &candidates).await?;
                    page.mark_forkable(&forkable);
                }
                Ok(Json(page))
            })
        },
    )
    .await
}

async fn read_room(
    State(state): State<AppState>,
    actor: Actor,
    Path(room_id): Path<Uuid>,
    headers: HeaderMap,
    Query(query): Query<RoomQuery>,
) -> Result<Json<Room>, ApiError> {
    read_room_snapshot(
        &state,
        &actor,
        &headers,
        room_id,
        query.agent_id,
        |db, membership, actor, headers| {
            Box::pin(async move {
                if query.document_id.is_some() {
                    return Err(RoomReadError::Api(forbidden(headers)));
                }
                let dialogue_allowed = lock_human_dialogue_for_role(
                    db,
                    membership.agent_id,
                    actor.user.id,
                    actor.role_id,
                )
                .await?;
                Ok(Json(
                    native_history::room(db, membership, dialogue_allowed).await?,
                ))
            })
        },
    )
    .await
}

#[cfg(test)]
pub(in crate::app::chat) mod tests;
