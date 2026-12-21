//! Previews require a visible message and independent current resource access.

use super::*;
use crate::{
    app::{
        document, file_share, work,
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
    let mut db = state.pool.begin().await?;
    access::require(&mut db, actor, headers, ACCESS, forbidden).await?;
    if viewer.is_some_and(|id| id < 1)
        || requested.is_some_and(|uri| uri.is_empty() || uri.chars().count() > 2048)
    {
        return Err(invalid_filters(headers));
    }
    // A personal image receipt belongs to the human author's selected role.
    if viewer.is_some() {
        return Err(forbidden(headers));
    }
    let target = native_input::lock_target(&mut db, room, actor.user.id)
        .await
        .map_err(|_| ApiError::internal())?
        .ok_or_else(|| forbidden(headers))?;
    if let Some(uri) = requested
        && let Some(id) = file_share::managed::file_id(uri)
    {
        let Some(role) = actor.role_id else { return Ok(None) };
        let references = native_resources::personal_attachments(
            &mut db, room, message, target.agent_id, actor.user.id, role,
        ).await.map_err(|_| ApiError::internal())?;
        if !references.iter().any(|reference| reference == uri) {
            return Ok(None);
        }
        let root = configured_file_root().ok_or_else(missing)?;
        let file = file_share::open_managed_file(&mut db, &root, target.agent_id, id).await?;
        return Ok(managed_image(id, file.name, file.media_type, file.size)
            .map(|item| (db, uri.to_owned(), item)));
    }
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

fn managed_image(id: Uuid, name: String, media_type: String, size: u64) -> Option<file_share::ChatImage> {
    if !matches!(media_type.as_str(), "image/png" | "image/jpeg") || !(1..=LIMIT as u64).contains(&size) {
        return None;
    }
    Some(file_share::ChatImage {
        id, name, media_type, size, subtitle: String::new(), metadata: json!({"is_collection":false}),
    })
}

fn reference_preview(uri: &str, kind: &str, title: &str, metadata: Value) -> Value {
    json!({
        "uri":uri,"deleted":false,"kind":kind,"title":title,"subtitle":"",
        "description":"","media_type":"text/plain","content":null,"content_format":"none",
        "truncated":false,"image_available":false,"download_available":false,
        "open_mode":"inline","external_url":null,"embed_url":null,"metadata":metadata,
    })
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
    let agent = panels::panel_agent(&mut db, room, &actor, &headers, query.agent_id).await?;
    let (uris, native_image) =
        native_history::repository::message_references(&mut db, room, message)
            .await?
            .ok_or_else(missing)?;
    let mut previews = Vec::new();
    let mut deferred = Vec::new();
    for uri in uris.iter().take(8) {
        if let Some(id) = uri
            .strip_prefix("document://")
            .and_then(|raw| raw.parse::<Uuid>().ok())
            && let Some(item) =
                document::message_document_preview(&mut db, &actor, agent, id, uri).await?
        {
            previews.push(item);
        } else if let Some(id) = uri.strip_prefix("document://folders/")
            .and_then(|raw| raw.strip_suffix('/').unwrap_or(raw).parse::<Uuid>().ok())
            && let Some(folder) = document::message_folder(&mut db, &actor, agent, id).await?
            && let Some(title) = folder["name"].as_str()
        {
            previews.push(reference_preview(uri, "resource", title, folder["metadata"].clone()));
        } else if let Some(id) = uri.strip_prefix("galaris://work/")
            .and_then(|raw| raw.parse::<Uuid>().ok())
            && let Some(label) = work::message_work_label(&mut db, &actor, agent, id).await?
        {
            previews.push(reference_preview(uri, "work", &label, json!({})));
        } else if query.agent_id.is_none() && file_share::managed::file_id(uri).is_some()
            || STANDALONE && uri.starts_with("https://") && uri.chars().count() <= 2048
        {
            deferred.push((previews.len(), uri));
        }
    }
    db.commit().await?;
    let mut metadata = std::collections::HashMap::new();
    if let Some(role) = actor.role_id
        && deferred.iter().any(|(_, uri)| uri.starts_with("file://"))
    {
        let mut db = state.pool.begin().await?;
        access::require(&mut db, &actor, &headers, ACCESS, forbidden).await?;
        let references = native_resources::personal_attachments(
            &mut db, room, message, agent, actor.user.id, role,
        ).await.map_err(|_| ApiError::internal())?;
        let ids: Vec<_> = deferred.iter().filter(|(_, uri)| references.contains(uri))
            .filter_map(|(_, uri)| file_share::managed::file_id(uri)).collect();
        metadata = file_share::managed_metadata(&mut db, agent, &ids).await?;
        db.commit().await?;
    }
    for (index, uri) in deferred.into_iter().rev() {
        let item = if let Some(id) = file_share::managed::file_id(uri) {
            metadata.remove(&id)
                .and_then(|(name, media, size)| managed_image(id, name, media, size))
                .map(|item| image_preview(uri, item))
        } else {
            image::web_preview(uri).await
        };
        if let Some(item) = item {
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
