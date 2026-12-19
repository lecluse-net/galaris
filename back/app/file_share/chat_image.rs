//! Resolve a canonical image URI without copying the file or changing its owner.

use serde_json::{Value, json};
use sqlx::{Postgres, Transaction};
use uuid::Uuid;

use crate::app::{document, harness::contracts::InferenceError, messenger::native_resources};

pub(crate) async fn resolve_chat_file(
    db: &mut Transaction<'_, Postgres>,
    room: Uuid,
    agent: i32,
    requester: i32,
    role: i32,
    uri: &str,
) -> Result<Option<(Uuid, bool)>, InferenceError> {
    let Some((parent, file)) = attachment_ids(uri) else {
        return native_resources::resolve_chat_file(db, room, agent, requester, role, uri).await;
    };
    if native_resources::lock_chat_target(db, room, agent, requester, role)
        .await?
        .is_none()
    {
        return Ok(None);
    }
    let entry = document::lock_owned_attachment(db, parent, file, agent, requester, Some(role))
        .await
        .map_err(|_| InferenceError::Storage)?;
    Ok(entry.map(|entry| {
        (
            entry.id,
            matches!(entry.media_type.as_str(), "image/png" | "image/jpeg"),
        )
    }))
}

pub(crate) async fn resolve_chat_image(
    db: &mut Transaction<'_, Postgres>,
    room: Uuid,
    agent: i32,
    requester: i32,
    role: i32,
    uri: &str,
) -> Result<Option<Uuid>, InferenceError> {
    if !uri.starts_with("document://") {
        return native_resources::resolve_chat_image(db, room, agent, requester, role, uri).await;
    }
    Ok(document_image(db, room, agent, requester, role, uri)
        .await?
        .map(|image| image.id))
}

pub(crate) struct Image {
    pub id: Uuid,
    pub name: String,
    pub media_type: String,
    pub size: u64,
    pub subtitle: String,
    pub metadata: Value,
}

pub(crate) async fn describe_chat_image(
    db: &mut Transaction<'_, Postgres>,
    room: Uuid,
    agent: i32,
    requester: i32,
    role: i32,
    uri: &str,
) -> Result<Option<Image>, InferenceError> {
    if uri.starts_with("document://") {
        return document_image(db, room, agent, requester, role, uri).await;
    }
    let Some(id) =
        native_resources::resolve_chat_image(db, room, agent, requester, role, uri).await?
    else {
        return Ok(None);
    };
    let row = sqlx::query_as::<_, (String, String, i64)>(
        "SELECT name,media_type,size_bytes FROM public.files
         WHERE id=$1 AND media_type IN ('image/png','image/jpeg') AND size_bytes>0",
    )
    .bind(id)
    .fetch_optional(&mut **db)
    .await
    .map_err(|_| InferenceError::Storage)?;
    Ok(row.map(|(name, media_type, size)| Image {
        id,
        name,
        media_type,
        size: size as u64,
        subtitle: String::new(),
        metadata: json!({"is_collection":false}),
    }))
}

pub(crate) fn attachment_ids(uri: &str) -> Option<(Uuid, Uuid)> {
    let locator = uri.strip_prefix("document://")?;
    let (parent, file) = locator.split_once("/attachments/")?;
    let parent = Uuid::parse_str(parent).ok()?;
    let file = Uuid::parse_str(file).ok()?;
    (locator == format!("{parent}/attachments/{file}")).then_some((parent, file))
}

async fn document_image(
    db: &mut Transaction<'_, Postgres>,
    room: Uuid,
    agent: i32,
    requester: i32,
    role: i32,
    uri: &str,
) -> Result<Option<Image>, InferenceError> {
    let Some((parent, file)) = attachment_ids(uri) else {
        return Ok(None);
    };
    if native_resources::lock_chat_target(db, room, agent, requester, role)
        .await?
        .is_none()
    {
        return Ok(None);
    }
    let entry = document::lock_owned_image(db, parent, file, agent, requester, Some(role))
        .await
        .map_err(|_| InferenceError::Storage)?;
    Ok(entry.map(|entry| Image {
        id: entry.id,
        name: entry.name,
        media_type: entry.media_type,
        size: entry.size_bytes,
        subtitle: entry.created_at.to_rfc3339(),
        metadata: json!({"is_collection":false,"document_id":parent,"attachment_id":file,
            "memory_item_id":entry.memory_item_id}),
    }))
}

/// Shared thumbnails carry no rights. Prove the same manager scope as a
/// managed file read before returning the thumbnail.
#[cfg(target_os = "linux")]
pub(crate) async fn readable_html_file(
    db: &mut Transaction<'_, Postgres>,
    actor: &crate::core::user::Actor,
    agent: i32,
    file: Uuid,
) -> Result<bool, crate::core::http::ApiError> {
    use crate::core::authorize;
    if !authorize::lock_any(
        db,
        actor.user.id,
        actor.role_id,
        &["FILE_ACCESS", "FILE_EDIT"],
    )
    .await?
        || !super::access::manages(db, actor, agent).await?
    {
        return Ok(false);
    }
    let metadata = super::managed_metadata(db, agent, &[file]).await?;
    Ok(metadata.get(&file).is_some_and(|(_, media, size)| {
        let mime = media.split(';').next().unwrap_or_default().trim();
        (1..=64 * 1024 * 1024).contains(size)
            && (mime.eq_ignore_ascii_case("text/html") || mime.eq_ignore_ascii_case("application/xhtml+xml"))
    }))
}
