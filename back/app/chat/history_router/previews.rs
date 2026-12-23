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
    Router::new()
        .route(
            "/api/chat/rooms/{room_id}/messages/{message_id}/previews",
            get(list),
        )
        .route(
            "/api/chat/rooms/{room_id}/messages/{message_id}/previews/image",
            get(image::read),
        )
        .route(
            "/api/chat/rooms/{room_id}/messages/{message_id}/previews/html/{index}",
            get(html::read),
        )
        .route(
            "/api/chat/rooms/{room_id}/messages/{message_id}/previews/content",
            get(content),
        )
}

mod image;
mod html;

#[derive(Deserialize)]
struct ContentQuery {
    agent_id: Option<i32>,
    uri: String,
}

fn missing() -> ApiError {
    ApiError::new(StatusCode::NOT_FOUND, "Resource not found.")
}

enum PreviewSource {
    Image(file_share::ChatImage),
    File(Uuid, file_share::ManagedDownload),
}

async fn authorized_preview(
    state: &AppState,
    actor: &Actor,
    headers: &HeaderMap,
    (room, message): (Uuid, Uuid),
    viewer: Option<i32>,
    requested: Option<&str>,
) -> Result<Option<(Tx, String, PreviewSource)>, ApiError> {
    let mut db = state.pool.begin().await?;
    access::require(&mut db, actor, headers, ACCESS, forbidden).await?;
    if viewer.is_some_and(|id| id < 1)
        || requested.is_some_and(|uri| uri.is_empty() || uri.chars().count() > 2048)
    {
        return Err(invalid_filters(headers));
    }
    // Personal Chat files require the human viewer's current role.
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
        let references = native_resources::preview_file_references(
            &mut db, room, message, target.agent_id, actor.user.id, role,
        ).await.map_err(|_| ApiError::internal())?;
        if !references.iter().any(|reference| reference == uri) {
            return Ok(None);
        }
        let root = configured_file_root().ok_or_else(missing)?;
        let file = file_share::open_managed_file(&mut db, &root, target.agent_id, id).await?;
        return Ok((1..=LIMIT as u64).contains(&file.size)
            .then(|| (db, uri.to_owned(), PreviewSource::File(id, file))));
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
        .map(|item| (db, image.uri, PreviewSource::Image(item))))
}

fn reference_preview(uri: &str, kind: &str, title: &str, metadata: Value) -> Value {
    json!({
        "uri":uri,"deleted":false,"kind":kind,"title":title,"subtitle":"",
        "description":"","media_type":"text/plain","content":null,"content_format":"none",
        "truncated":false,"image_available":false,"download_available":false,
        "open_mode":"inline","external_url":null,"embed_url":null,"metadata":metadata,
    })
}

async fn list(
    State(state): State<AppState>,
    crate::core::user::LocalizedAccount(actor, headers): crate::core::user::LocalizedAccount,
    path: Result<Path<(Uuid, Uuid)>, axum::extract::rejection::PathRejection>,
    query: Result<Query<Viewer>, axum::extract::rejection::QueryRejection>,
) -> Result<Json<Vec<Value>>, ApiError> {
    let target = path
        .ok()
        .zip(query.ok())
        .map(|(Path((room, message)), Query(viewer))| {
            (room, viewer.agent_id, (message, viewer.agent_id))
        });
    let (mut db, room, agent, (message, viewer)) =
        panels::open_panel(&state, &actor, &headers, &[ACCESS], target).await?;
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
        } else if viewer.is_none() && file_share::managed::file_id(uri).is_some()
            || uri.starts_with("https://") && uri.chars().count() <= 2048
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
        let references = native_resources::preview_file_references(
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
                .filter(|(_, _, size)| (1..=LIMIT as u64).contains(size))
                .map(|(name, media, size)| {
                    file_preview(uri, &name, "", &media, size, json!({"is_collection":false}))
                })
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
        && viewer.is_none()
        && let Some((db, uri, PreviewSource::Image(item))) =
            authorized_preview(&state, &actor, &headers, (room, message), None, None).await?
    {
        db.commit().await?;
        previews.insert(0, file_preview(
            &uri, &item.name, &item.subtitle, &item.media_type, item.size, item.metadata,
        ));
    }
    Ok(Json(previews))
}

#[derive(Deserialize)]
struct Viewer {
    agent_id: Option<i32>,
}

fn file_preview(uri: &str, name: &str, subtitle: &str, media: &str, size: u64, metadata: Value) -> Value {
    json!({
        "uri":uri,"deleted":false,"kind":"file","title":name,"subtitle":subtitle,
        "description":"","media_type":media,"content":null,"content_format":"none",
        "truncated":false,"image_available":false,"download_available":size <= LIMIT as u64,
        "open_mode":"inline","external_url":null,"embed_url":null,"metadata":metadata,
    })
}

async fn content(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path(ids): Path<(Uuid, Uuid)>,
    Query(query): Query<ContentQuery>,
) -> Result<Response, ApiError> {
    let (mut db, _, source) = authorized_preview(
        &state,
        &actor,
        &headers,
        ids,
        query.agent_id,
        Some(&query.uri),
    )
    .await?
    .ok_or_else(missing)?;
    let id = match source {
        PreviewSource::Image(item) => item.id,
        PreviewSource::File(id, file) if matches!(file.media_type.as_str(), "image/png" | "image/jpeg") => id,
        PreviewSource::File(_, file) => {
            db.commit().await?;
            return file_share::present_managed_file(file, &headers, true).await;
        }
    };
    let root = configured_file_root().ok_or_else(missing)?;
    let image = read_immutable_image(&mut db, &root, id, LIMIT)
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
