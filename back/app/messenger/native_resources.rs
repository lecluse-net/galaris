//! Resolve a published local image for the authenticated authors of native Chat turns.

use sqlx::{Postgres, Transaction};
use uuid::Uuid;

use crate::{
    app::agent::dialogue::lock_human_dialogue_for_role, app::harness::contracts::InferenceError,
    core::authorize,
};

use super::{native_history::VISIBLE_MESSAGES, native_input};

#[cfg(target_os = "linux")]
pub(crate) mod files;

/// Bind the requesting role and recipient to the current direct Chat.
pub(crate) async fn lock_chat_target(
    db: &mut Transaction<'_, Postgres>,
    room_id: Uuid,
    agent_id: i32,
    requester: i32,
    selected_role: i32,
) -> Result<Option<native_input::Target>, InferenceError> {
    if selected_role <= 0 {
        return Ok(None);
    }

    let Some(target) = native_input::lock_target(db, room_id, requester).await? else {
        return Ok(None);
    };
    if target.agent_id != agent_id
        || !authorize::lock_any(db, requester, Some(selected_role), &["CHAT_SEND"])
            .await
            .map_err(storage)?
    {
        return Ok(None);
    }
    let manager = sqlx::query_scalar::<_, i32>(
        "SELECT user_id FROM public.agents
         WHERE id = $1 AND deleted_at IS NULL
           AND NOT EXISTS (
               SELECT FROM public.connections
               WHERE agent_id = $1 AND service_id = $2 AND active AND id <> $3
           )
         FOR SHARE",
    )
    .bind(agent_id)
    .bind(target.service_id)
    .bind(target.connection_id)
    .fetch_optional(&mut **db)
    .await
    .map_err(storage)?;
    let Some(manager) = manager else {
        return Ok(None);
    };
    if (manager != requester
        && !authorize::lock_any(db, requester, Some(selected_role), &["AGENT_MANAGE_ALL"])
            .await
            .map_err(storage)?)
        || !lock_human_dialogue_for_role(db, agent_id, requester, Some(selected_role))
            .await
            .map_err(storage)?
        || !native_input::channel_enabled(db).await.map_err(storage)?
        || !native_input::target_enabled(db, &target)
            .await
            .map_err(storage)?
    {
        return Ok(None);
    }

    Ok(Some(target))
}

pub(crate) async fn resolve_chat_image(
    db: &mut Transaction<'_, Postgres>,
    room_id: Uuid,
    agent_id: i32,
    requester: i32,
    selected_role: i32,
    uri: &str,
) -> Result<Option<Uuid>, InferenceError> {
    Ok(
        resolve_chat_file(db, room_id, agent_id, requester, selected_role, uri)
            .await?
            .and_then(|(id, image)| image.then_some(id)),
    )
}

/// Require the same published message, room, agent and file rights for every MIME type.
pub(crate) async fn resolve_chat_file(
    db: &mut Transaction<'_, Postgres>,
    room_id: Uuid,
    agent_id: i32,
    requester: i32,
    selected_role: i32,
    uri: &str,
) -> Result<Option<(Uuid, bool)>, InferenceError> {
    let Some((locator, attachment_id)) = attachment_reference(uri) else {
        return Ok(None);
    };
    let Some(target) =
        lock_chat_target(db, room_id, agent_id, requester, selected_role).await?
    else {
        return Ok(None);
    };
    if !authorize::lock_any(
        db,
        requester,
        Some(selected_role),
        &["FILE_ACCESS", "FILE_EDIT"],
    )
    .await
    .map_err(storage)?
    {
        return Ok(None);
    }

    // Chat registers the local Messenger attachment UUID under the exact
    // room URI. The alias alone does not establish a published attachment.
    sqlx::query_as(&format!(
        "SELECT stored.id, coalesce(file.kind = 'image' AND lower(file.mime_type) LIKE 'image/%'
                    AND lower(stored.media_type) LIKE 'image/%',false)
         FROM public.messenger_files file
         JOIN public.messenger_message_files attachment ON attachment.file_id = file.id
         JOIN public.messenger_messages message ON message.id = attachment.message_id
         JOIN public.messenger_rooms room ON room.id = message.messenger_room_id
         JOIN public.file_agent_access rights ON rights.file_id=file.id AND rights.agent_id=$7 AND rights.in_chat
         JOIN public.file_aliases alias ON alias.uri = $6 AND alias.file_id = file.id
         JOIN public.files stored ON stored.id = alias.file_id AND stored.backend = 'disk'
              AND stored.deleted_at IS NULL AND stored.purged_at IS NULL
         WHERE {VISIBLE_MESSAGES}
           AND room.external_id = $5
           AND file.id = $4 AND file.connection_id = $2 AND file.deleted_at IS NULL
         ORDER BY message.journal_position LIMIT 1
         FOR SHARE OF message, attachment, file, alias, stored",
    ))
    .bind(room_id)
    .bind(target.connection_id)
    .bind(target.service_id)
    .bind(attachment_id)
    .bind(locator)
    .bind(uri)
    .bind(agent_id)
    .fetch_optional(&mut **db)
    .await
    .map_err(storage)
}

/// A tool running on behalf of the managed agent has no interactive role
/// switch. Require its owner's active default role and a published message.
#[cfg(target_os = "linux")]
pub(crate) async fn published_pdf(
    db: &mut Transaction<'_, Postgres>,
    agent: i32,
    requester: i32,
    uri: &str,
) -> Result<Option<(Uuid, String)>, InferenceError> {
    let Some((locator, file)) = attachment_reference(uri) else {
        return Ok(None);
    };
    let Some((room, role)) = sqlx::query_as::<_, (Uuid, i32)>(
        "SELECT r.id,a.role_id FROM public.messenger_rooms r
         JOIN public.connections c ON c.id=r.connection_id AND c.active AND c.agent_id=$1
         JOIN public.agents g ON g.id=c.agent_id AND g.user_id=$2 AND g.deleted_at IS NULL
         JOIN public.assignments a ON a.user_id=g.user_id AND a.is_default AND a.deleted_at IS NULL
         WHERE r.external_id=$3 AND r.kind='direct' AND r.deleted_at IS NULL
         FOR SHARE OF r,c,g,a",
    )
    .bind(agent)
    .bind(requester)
    .bind(locator)
    .fetch_optional(&mut **db)
    .await
    .map_err(storage)?
    else {
        return Ok(None);
    };
    if lock_chat_target(db, room, agent, requester, role)
        .await?
        .is_none()
        || !authorize::lock_any(db, requester, Some(role), &["FILE_ACCESS", "FILE_EDIT"])
            .await
            .map_err(storage)?
    {
        return Ok(None);
    }
    let Some(item) = files::attachment(db, room, file, requester, Some(agent), None)
        .await
        .map_err(storage)?
    else {
        return Ok(None);
    };
    if item.mime_type != "application/pdf" || !(1..=64_000_000).contains(&item.size) {
        return Ok(None);
    }
    Ok(Some((file, item.sha256)))
}

fn attachment_reference(uri: &str) -> Option<(&str, Uuid)> {
    if uri.len() > 2048 {
        return None;
    }
    let (locator, attachment) = uri.strip_prefix("chat://")?.split_once('/')?;
    // Native direct locators use ordinary unescaped characters, including the
    // colon separators in Chat's generated locators.
    if matches!(locator, "" | "." | "..")
        || !locator
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"!$&'()*+,-.;=@_~:".contains(&byte))
    {
        return None;
    }
    let id = Uuid::parse_str(attachment).ok()?;
    (id.hyphenated().encode_lower(&mut Uuid::encode_buffer()) == attachment)
        .then_some((locator, id))
}

fn storage(error: sqlx::Error) -> InferenceError {
    tracing::error!(%error, "Could not resolve a native Chat image");
    InferenceError::Storage
}

#[cfg(test)]
mod tests;

#[cfg(test)]
pub(crate) mod image_fixture;

/// Only the exact image explicitly attached to a live, visible inbound message
/// is previewable. A URI in human text grants no access to the named resource.
pub(crate) async fn published_image(
    db: &mut Transaction<'_, Postgres>,
    target: &native_input::Target,
    message: Uuid,
) -> Result<Option<Option<native_input::ConversationImage>>, sqlx::Error> {
    let row = sqlx::query_as::<_,(Option<serde_json::Value>,Option<serde_json::Value>)>(&format!(
        "SELECT CASE WHEN NOT (message.metadata ? 'rust_chat_file') THEN message.metadata->'resource_uris' END,
                CASE WHEN message.direction='inbound' AND message.requester_user_id=$5
                      AND message.sender_messenger_user_id=$6 THEN message.metadata->'rust_native_image' END
         FROM public.messenger_messages message WHERE {VISIBLE_MESSAGES}
           AND message.id=$4 FOR SHARE OF message"
    )).bind(target.room_id).bind(target.connection_id).bind(target.service_id).bind(message).bind(target.requester).bind(target.sender_id)
        .fetch_optional(&mut **db).await?;
    Ok(row.map(|(resources, binding)| {
        let resources = resources?;
        let [uri] = resources.as_array()?.as_slice() else {
            return None;
        };
        Some(native_input::ConversationImage {
            message_id: message,
            uri: uri.as_str()?.to_owned(),
            binding: serde_json::from_value(binding?).ok()?,
        })
    }))
}
