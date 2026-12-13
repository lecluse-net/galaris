//! Previews require a visible message and independent current resource access.

use super::*;
use crate::{
    app::{
        document, file_share,
        messenger::{native_input, native_resources},
    },
    core::storage::{configured_file_root, read_immutable_image},
};
use axum::response::{IntoResponse, Response};
use serde_json::{Value, json};

const LIMIT: usize = 64 * 1024 * 1024;
type Tx = Transaction<'static, Postgres>;

pub(super) fn routes() -> Router<AppState> {
    preview_routes::<true>()
        .route(
            "/api/chat/rooms/{room_id}/messages/{message_id}/previews/image",
            get(image::read),
        )
        .route(
            "/api/chat/rooms/{room_id}/messages/{message_id}/previews/content",
            get(content),
        )
}

pub(super) fn list_routes() -> Router<AppState> {
    preview_routes::<false>()
}

mod image;

fn preview_routes<const STANDALONE: bool>() -> Router<AppState> {
    Router::new().route(
        "/api/chat/rooms/{room_id}/messages/{message_id}/previews",
        get(list::<STANDALONE>),
    )
}

#[derive(Deserialize)]
struct ContentQuery {
    agent_id: Option<i32>,
    uri: String,
}

fn missing() -> ApiError {
    ApiError::new(StatusCode::NOT_FOUND, "Resource not found.")
}

async fn authorized_image(
    state: &AppState,
    actor: &Actor,
    headers: &HeaderMap,
    (room, message): (Uuid, Uuid),
    viewer: Option<i32>,
    requested: Option<&str>,
) -> Result<Option<(Tx, String, file_share::ChatImage)>, ApiError> {
    authorize::require_any(&state.pool, actor, headers, &[ACCESS]).await?;
    if viewer.is_some_and(|id| id < 1)
        || requested.is_some_and(|uri| uri.is_empty() || uri.chars().count() > 2048)
    {
        return Err(invalid_filters(headers));
    }
    // A personal image receipt belongs to the human author's selected role.
    if viewer.is_some() {
        return Err(forbidden(headers));
    }
    let mut db = state.pool.begin().await?;
    if lock_chat_grant(&mut db, actor, ACCESS).await?.is_none() {
        return Err(forbidden(headers));
    }
    let target = native_input::lock_target(&mut db, room, actor.user.id)
        .await
        .map_err(|_| ApiError::internal())?
        .ok_or_else(|| forbidden(headers))?;
    let Some(image) = native_resources::published_image(&mut db, &target, message)
        .await?
        .ok_or_else(missing)?
    else {
        return Ok(None);
    };
    if requested.is_some_and(|uri| uri != image.uri) || Some(image.binding.role_id) != actor.role_id
    {
        return Ok(None);
    }
    let resolved = file_share::describe_chat_image(
        &mut db,
        room,
        target.agent_id,
        actor.user.id,
        image.binding.role_id,
        &image.uri,
    )
    .await
    .map_err(|_| ApiError::internal())?;
    Ok(resolved
        .filter(|item| item.id == image.binding.file_id)
        .map(|item| (db, image.uri, item)))
}

async fn list<const STANDALONE: bool>(
    State(state): State<AppState>,
    crate::core::user::LocalizedAccount(actor, headers): crate::core::user::LocalizedAccount,
    path: Result<Path<(Uuid, Uuid)>, axum::extract::rejection::PathRejection>,
    query: Result<Query<Viewer>, axum::extract::rejection::QueryRejection>,
) -> Result<Json<Vec<Value>>, ApiError> {
    let mut db =
        super::super::recipients_router::authorize_snapshot(&state, &actor, &headers, &[ACCESS])
            .await?;
    let Path((room, message)) = path.map_err(|_| invalid_filters(&headers))?;
    let Query(query) = query.map_err(|_| invalid_filters(&headers))?;
    if query.agent_id.is_some_and(|id| id < 1) {
        return Err(invalid_filters(&headers));
    }
    let global = query.agent_id.is_some()
        && authorize::lock_any(&mut db, actor.user.id, actor.role_id, &["AGENT_MANAGE_ALL"])
            .await?;
    let agent =
        panels::panel_agent(&mut db, room, &actor, &headers, query.agent_id, global).await?;
    let (uris, native_image) =
        native_history::repository::message_references(&mut db, room, message)
            .await?
            .ok_or_else(missing)?;
    let mut previews = Vec::new();
    let mut web = Vec::new();
    for uri in uris.iter().take(8) {
        if let Some(id) = uri
            .strip_prefix("document://")
            .and_then(|raw| raw.parse::<Uuid>().ok())
            && let Some(item) =
                document::message_document_preview(&mut db, &actor, agent, id, uri).await?
        {
            previews.push(item);
        } else if STANDALONE && uri.starts_with("https://") && uri.chars().count() <= 2048 {
            web.push((previews.len(), uri));
        }
    }
    db.commit().await?;
    for (index, uri) in web.into_iter().rev() {
        if let Some(item) = image::web_preview(uri).await {
            previews.insert(index, item);
        }
    }
    // Image receipts need an exclusive room writer lock. Release the read
    // snapshot before rechecking membership, message and immutable binding.
    if native_image
        && query.agent_id.is_none()
        && let Some((db, uri, item)) =
            authorized_image(&state, &actor, &headers, (room, message), None, None).await?
    {
        db.commit().await?;
        previews.insert(0, image_preview(&uri, item));
    }
    Ok(Json(previews))
}

#[derive(Deserialize)]
struct Viewer {
    agent_id: Option<i32>,
}

fn image_preview(uri: &str, item: file_share::ChatImage) -> Value {
    json!({
        "uri":uri,"deleted":false,"kind":"file","title":item.name,"subtitle":item.subtitle,
        "description":"","media_type":item.media_type,"content":null,"content_format":"none",
        "truncated":false,"image_available":false,"download_available":item.size <= LIMIT as u64,
        "open_mode":"inline","external_url":null,"embed_url":null,"metadata":item.metadata,
    })
}

async fn content(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path(ids): Path<(Uuid, Uuid)>,
    Query(query): Query<ContentQuery>,
) -> Result<Response, ApiError> {
    let (mut db, _, item) = authorized_image(
        &state,
        &actor,
        &headers,
        ids,
        query.agent_id,
        Some(&query.uri),
    )
    .await?
    .ok_or_else(missing)?;
    let root = configured_file_root().ok_or_else(missing)?;
    let image = read_immutable_image(&mut db, &root, item.id, LIMIT)
        .await
        .map_err(|_| missing())?;
    db.commit().await?;
    Ok((
        [
            ("Content-Type", image.media_type),
            ("Cache-Control", "private, no-store"),
            ("X-Content-Type-Options", "nosniff"),
        ],
        image.bytes,
    )
        .into_response())
}

#[cfg(test)]
mod tests;
