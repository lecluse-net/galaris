use axum::{
    Json, Router,
    extract::{Query, State},
    http::{HeaderMap, StatusCode},
    routing::get,
};
use serde::Deserialize;
use uuid::Uuid;

use super::message_router::lock_chat_grant;
use crate::{
    app::messenger::native_room_list::{self, RoomFilters, RoomPage, RoomParticipant},
    core::{
        authorize,
        http::{ApiError, AppState, localized},
        user::{Actor, LocalizedAccount},
    },
};

const ACCESS: &str = "CHAT_ACCESS";

mod participants;
pub(crate) use participants::routes as participant_routes;

pub(crate) fn routes() -> Router<AppState> {
    participant_routes().merge(list_routes())
}

pub(super) fn list_routes() -> Router<AppState> {
    Router::new().route("/api/chat/rooms", get(read_rooms))
}

#[derive(Deserialize)]
#[serde(default)]
struct ListQuery {
    page: i64,
    page_size: i64,
    search: String,
    #[serde(deserialize_with = "boolean")]
    include_external: bool,
    #[serde(deserialize_with = "boolean")]
    include_archived: bool,
    recent_days: Option<i32>,
    #[serde(deserialize_with = "boolean")]
    unread_only: bool,
    agent_id: Option<i32>,
    document_id: Option<Uuid>,
    participant: Option<String>,
}

impl Default for ListQuery {
    fn default() -> Self {
        Self {
            page: 1,
            page_size: 50,
            search: String::new(),
            include_external: true,
            include_archived: false,
            recent_days: None,
            unread_only: false,
            agent_id: None,
            document_id: None,
            participant: None,
        }
    }
}

fn boolean<'de, D: serde::Deserializer<'de>>(d: D) -> Result<bool, D::Error> {
    crate::core::http::query_flag(Some(&String::deserialize(d)?))
        .ok()
        .flatten()
        .ok_or_else(|| serde::de::Error::custom("Expected a boolean"))
}

async fn read_rooms(
    State(state): State<AppState>,
    LocalizedAccount(actor, headers): LocalizedAccount,
    query: Result<Query<ListQuery>, axum::extract::rejection::QueryRejection>,
) -> Result<Json<RoomPage>, ApiError> {
    let Query(query) = query.map_err(|_| invalid_filters(&headers))?;
    if query.page < 1
        || !(1..=500).contains(&query.page_size)
        || !valid_search(&query.search)
        || query
            .recent_days
            .is_some_and(|days| !(1..=365).contains(&days))
        || query.agent_id.is_some_and(|id| id < 1)
        || query
            .participant
            .as_deref()
            .is_some_and(|value| !valid_participant(value))
    {
        return Err(invalid_filters(&headers));
    }
    let mut page = snapshot(&state, &actor, &headers, &query).await?;
    let providers = page.providers();
    if !providers.is_empty() {
        // Never hold database locks across a provider request. Recheck the
        // membership and document grants before returning any delayed data.
        let counts = crate::app::messenger::unread::counts(&state, providers).await;
        page = snapshot(&state, &actor, &headers, &query).await?;
        page.apply_counts(&counts);
    }
    Ok(Json(page))
}

async fn snapshot(
    state: &AppState, actor: &Actor, headers: &HeaderMap, query: &ListQuery,
) -> Result<RoomPage, ApiError> {
    let mut db = super::recipients_router::authorize_snapshot(state, actor, headers, &[ACCESS]).await?;
    let global = managed_view(&mut db, actor, headers, query.agent_id).await?;
    let document_agents = match query.document_id {
        Some(id) => Some(crate::app::document::chat_readers(&mut db, actor, id).await?),
        None => None,
    };
    let rooms = native_room_list::list(
        &mut db,
        actor,
        RoomFilters {
            agent: query.agent_id,
            global,
            include_external: query.include_external,
            document_agents: document_agents.as_deref(),
            page: query.page,
            page_size: query.page_size,
            search: &query.search,
            include_archived: query.include_archived,
            recent_days: query.recent_days,
            unread_only: query.unread_only,
            participant: query.participant.as_deref(),
        },
    )
    .await?;
    db.commit().await?;
    Ok(rooms)
}

async fn managed_view(
    db: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    actor: &Actor,
    headers: &HeaderMap,
    agent: Option<i32>,
) -> Result<bool, ApiError> {
    let Some(agent) = agent else { return Ok(false); };
    if lock_chat_grant(db, actor, "CHAT_IMPERSONATE").await?.is_none() {
        return Err(forbidden(headers));
    }
    let global = authorize::lock_any(db, actor.user.id, actor.role_id, &["AGENT_MANAGE_ALL"]).await?;
    if !global && sqlx::query(
        "SELECT id FROM public.agents WHERE id=$1 AND user_id=$2 AND deleted_at IS NULL FOR SHARE",
    )
    .bind(agent)
    .bind(actor.user.id)
    .fetch_optional(&mut **db)
    .await?
    .is_none() {
        return Err(forbidden(headers));
    }
    Ok(global)
}

fn valid_search(value: &str) -> bool {
    !value.contains('\0') && value.chars().count() <= 200
}

fn valid_participant(value: &str) -> bool {
    if value.len() > 43 {
        return false;
    }
    match value.split_once(':') {
        Some(("agent" | "user", id)) => {
            matches!(id.as_bytes().first().copied(), Some(b'1'..=b'9'))
                && id.bytes().all(|b| b.is_ascii_digit())
        }
        Some(("member", id)) => {
            id.len() == 36 && id.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f' | b'-'))
        }
        _ => false,
    }
}

fn invalid_filters(headers: &HeaderMap) -> ApiError {
    ApiError::new(
        StatusCode::UNPROCESSABLE_ENTITY,
        localized(
            headers,
            [
                "Invalid Chat room filters.",
                "Filtres de salons Chat invalides.",
                "聊天室筛选条件无效。",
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
                "Chat room access denied.",
                "Accès au salon refusé.",
                "没有访问此聊天室的权限。",
            ],
        ),
    )
}

#[cfg(test)]
pub(in crate::app::chat) mod tests;
