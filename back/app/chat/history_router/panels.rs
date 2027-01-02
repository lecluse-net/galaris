//! Linked resources for the current text room. Dialogue access alone cannot grant
//! visibility into ongoing Work belonging to other rooms.

use super::super::recipients_router::{authorize_snapshot, lock_snapshot};
use super::*;
use crate::{
    app::{document, work},
    core::user::LocalizedAccount,
};
use serde_json::Value;

use std::sync::LazyLock;

static ROOM_TREE: LazyLock<String> = LazyLock::new(|| {
    work::room_tree_sql(crate::app::conversation::activity::ROOM_ROUNDS)
});
static ROOM_PAGE: LazyLock<String> = LazyLock::new(|| work::room_page_sql(&ROOM_TREE));

const READ: &[&str] = &["WORK_ACCESS", "WORK_EDIT"];

// Personal room panels also follow linked external identities. File and topic
// actions keep their independent restrictions in the parent router.
async fn panel_agent(
    db: &mut Transaction<'_, Postgres>,
    room: Uuid,
    actor: &Actor,
    viewer: Option<i32>,
) -> Result<Option<i32>, sqlx::Error> {
    match viewer {
        Some(agent) => Ok(managed_room(db, room, actor, agent)
            .await?
            .map(|(id, _)| id)),
        None => {
            crate::app::messenger::native_preferences::conversation_agent(db, room, actor.user.id)
                .await
        }
    }
}

/// A prompt arriving after privilege lookup can invalidate the membership
/// snapshot. Retry both locks together, before loading or writing any content.
pub(super) async fn open_panel<T: Copy>(
    state: &AppState,
    actor: &Actor,
    headers: &HeaderMap,
    privileges: &[&str],
    target: Option<(Uuid, Option<i32>, T)>,
) -> Result<(Transaction<'static, Postgres>, Uuid, i32, T), ApiError> {
    retry_room_read(|| async {
        let mut db = lock_snapshot(state, actor, headers, privileges).await?;
        let (room, viewer, request) = target
            .filter(|(_, viewer, _)| viewer.is_none_or(|id| id > 0))
            .ok_or_else(|| RoomReadError::Api(invalid_filters(headers)))?;
        let agent = panel_agent(&mut db, room, actor, viewer)
            .await?
            .ok_or_else(|| RoomReadError::Api(forbidden(headers)))?;
        Ok((db, room, agent, request))
    })
    .await
}

#[derive(Deserialize)]
pub(super) struct Filters {
    agent_id: Option<i32>,
    from_message_id: Option<Uuid>,
    page: Option<i64>,
    page_size: Option<i64>,
}

#[derive(Clone, Copy)]
struct Window {
    anchor: Uuid,
    page: i64,
    size: i64,
}

fn panel_window(
    path: Option<Path<Uuid>>,
    query: Option<Query<Filters>>,
    default_size: i64,
) -> Option<(Uuid, Option<i32>, Window)> {
    let Path(room) = path?;
    let Query(query) = query?;
    let page = query.page.unwrap_or(1);
    let size = query.page_size.unwrap_or(default_size);
    let anchor = query.from_message_id?;
    (page > 0 && size > 0).then_some((
        room,
        query.agent_id,
        Window { anchor, page, size },
    ))
}

pub(super) async fn work(
    State(state): State<AppState>,
    LocalizedAccount(actor, headers): LocalizedAccount,
    path: Result<Path<Uuid>, axum::extract::rejection::PathRejection>,
    query: Result<Query<Filters>, axum::extract::rejection::QueryRejection>,
) -> Result<impl axum::response::IntoResponse, ApiError> {
    retry_room_read(|| async {
        let mut db = lock_snapshot(&state, &actor, &headers, READ).await?;
        let invalid = || RoomReadError::Api(invalid_filters(&headers));
        let denied = || RoomReadError::Api(forbidden(&headers));
        let room = path.as_ref().map_err(|_| invalid())?.0;
        let Query(query) = query.as_ref().map_err(|_| invalid())?;
        let page = query.page.unwrap_or(1);
        let size = query.page_size.unwrap_or(10);
        if page <= 0 || size < 1 || query.agent_id.is_some_and(|id| id < 1) {
            return Err(invalid());
        }
        // The managed viewer and the room's recipient may differ. Only
        // ownership of the recipient or global management exposes its work.
        let (agent, global) = if let Some(viewer) = query.agent_id {
            managed_room(&mut db, room, &actor, viewer)
                .await?
                .ok_or_else(denied)?
        } else {
            let global = authorize::lock_any(
                &mut db, actor.user.id, actor.role_id, &["AGENT_MANAGE_ALL"],
            ).await?;
            let agent = crate::app::messenger::native_preferences::conversation_agent(
                &mut db, room, actor.user.id,
            ).await?.ok_or_else(denied)?;
            (agent, global)
        };
        let manage = global || crate::app::agent::lock_manager(&mut db, agent).await?
            .ok_or(sqlx::Error::RowNotFound)? == actor.user.id;
        let result = work::room_page(
            &ROOM_PAGE,
            &mut db,
            room,
            query.from_message_id,
            manage.then_some(agent),
            page,
            size,
        )
        .await?;
        db.commit().await?;
        Ok(([(axum::http::header::CACHE_CONTROL, "private, no-store")], Json(result)))
    })
    .await
}

pub(super) async fn processes(
    State(state): State<AppState>,
    LocalizedAccount(actor, headers): LocalizedAccount,
    path: Result<Path<Uuid>, axum::extract::rejection::PathRejection>,
    query: Result<Query<Filters>, axum::extract::rejection::QueryRejection>,
) -> Result<impl axum::response::IntoResponse, ApiError> {
    let (mut db, room, _, Window { anchor, page, size }) = open_panel(
        &state,
        &actor,
        &headers,
        &["PROCESS_READ", "PROCESS_LAUNCH", "PROCESS_ADMIN"],
        panel_window(path.ok(), query.ok(), 50),
    )
    .await?;
    let result =
        crate::app::process::room_runs(&mut db, &actor, &headers, room, anchor, page, size).await?;
    db.commit().await?;
    Ok(([(axum::http::header::CACHE_CONTROL, "private, no-store")], Json(result)))
}

pub(super) async fn documents(
    State(state): State<AppState>,
    LocalizedAccount(actor, headers): LocalizedAccount,
    path: Result<Path<Uuid>, axum::extract::rejection::PathRejection>,
    query: Result<Query<Filters>, axum::extract::rejection::QueryRejection>,
) -> Result<impl axum::response::IntoResponse, ApiError> {
    let (mut db, room, agent, Window { anchor, page, size }) = open_panel(
        &state,
        &actor,
        &headers,
        &["DOCUMENT_ACCESS", "DOCUMENT_EDIT", "DOCUMENT_ADMIN"],
        panel_window(path.ok(), query.ok(), 10),
    )
    .await?;
    let extra = crate::app::conversation::activity::unindexed_documents(
        &mut db, room, anchor, agent, state.encryption.as_deref(),
    ).await?;
    let references = crate::app::conversation::activity::room_documents_sql(&ROOM_TREE);
    let result = document::room_documents(
        &references, &mut db, &actor, room, agent, anchor, page, size, extra,
    ).await?;
    db.commit().await?;
    Ok(([(axum::http::header::CACHE_CONTROL, "private, no-store")], Json(result)))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct NewDocument {
    title: String,
}

pub(super) async fn create_document(
    State(state): State<AppState>,
    LocalizedAccount(actor, headers): LocalizedAccount,
    path: Result<Path<Uuid>, axum::extract::rejection::PathRejection>,
    Query(params): Query<std::collections::HashMap<String, String>>,
    body: Result<Json<NewDocument>, axum::extract::rejection::JsonRejection>,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    let mut db = authorize_snapshot(&state, &actor, &headers, &["DOCUMENT_EDIT"]).await?;
    if !actor.web_session {
        actor.lock_identity(&mut db, &headers).await?;
    }
    let Path(room) = path.map_err(|_| invalid_filters(&headers))?;
    let viewer = params
        .get("agent_id")
        .and_then(|value| value.trim().parse::<i32>().ok())
        .filter(|id| *id > 0);
    // Impersonation requires its own grant and never substitutes for personal membership.
    if viewer.is_some() {
        panel_agent(&mut db, room, &actor, viewer)
            .await?
            .ok_or_else(|| forbidden(&headers))?;
    }
    let agent = panel_agent(&mut db, room, &actor, None)
        .await?
        .ok_or_else(|| {
            if viewer.is_some() {
                ApiError::new(StatusCode::NOT_FOUND, "Room not found.")
            } else {
                forbidden(&headers)
            }
        })?;
    let Json(input) = body.map_err(|_| invalid_filters(&headers))?;
    let result = document::create_room_document(&mut db, &actor, room, agent, &input.title).await?;
    db.commit().await?;
    Ok((StatusCode::CREATED, Json(result)))
}
