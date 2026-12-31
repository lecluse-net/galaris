//! Resolve a published local image for the authenticated authors of native Chat turns.

use std::{borrow::Cow, collections::BTreeMap};

use sqlx::{Postgres, Transaction};
use uuid::Uuid;

use crate::{
    app::inference::contracts::InferenceError,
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
    lock_target(db, room_id, agent_id, requester, selected_role, false).await
}

async fn lock_target(
    db: &mut Transaction<'_, Postgres>,
    room_id: Uuid,
    agent_id: i32,
    requester: i32,
    selected_role: i32,
    require_files: bool,
) -> Result<Option<native_input::Target>, InferenceError> {
    if selected_role <= 0 {
        return Ok(None);
    }

    let Some(target) = native_input::lock_target(db, room_id, requester).await? else {
        return Ok(None);
    };
    if target.agent_id != agent_id {
        return Ok(None);
    }
    let codes: &[&str] = if require_files {
        &["CHAT_SEND", "AGENT_MANAGE_ALL", "FILE_ACCESS", "FILE_EDIT"]
    } else {
        &["CHAT_SEND", "AGENT_MANAGE_ALL"]
    };
    let grants = authorize::lock_granted_codes_in(db, requester, Some(selected_role), codes)
        .await
        .map_err(storage)?;
    if !grants.contains("CHAT_SEND")
        || (require_files && !grants.contains("FILE_ACCESS") && !grants.contains("FILE_EDIT"))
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
    // File access requires management authority. The locks above already
    // prove the active human and agent, plus ownership or the selected
    // role's unrestricted dialogue grant. Team dialogue alone never suffices.
    if manager != requester && !grants.contains("AGENT_MANAGE_ALL")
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
    Ok(resolve_chat_files(db, room_id, agent_id, requester, selected_role, &[uri])
        .await?
        .pop()
        .flatten())
}

/// Share one live grant and room check across references in this operation.
/// Unrecognized, unavailable and out-of-room URIs each keep their own empty
/// result. Never infer access to one attachment from another one.
pub(crate) async fn resolve_chat_files(
    db: &mut Transaction<'_, Postgres>,
    room_id: Uuid,
    agent_id: i32,
    requester: i32,
    selected_role: i32,
    uris: &[impl AsRef<str>],
) -> Result<Vec<Option<(Uuid, bool)>>, InferenceError> {
    let mut results = vec![None; uris.len()];
    let references: Vec<_> = uris.iter().enumerate().filter_map(|(index, uri)| {
        let uri = uri.as_ref();
        let (locator, file) = attachment_reference(uri)?;
        Some((index, locator, file, uri))
    }).collect();
    if references.is_empty() {
        return Ok(results);
    }
    let Some(target) = lock_target(db, room_id, agent_id, requester, selected_role, true).await?
    else {
        return Ok(results);
    };
    let requested: BTreeMap<_, _> = references.iter()
        .filter(|(_, locator, _, _)| *locator == target.locator)
        .map(|&(_, _, file, uri)| (file, uri))
        .collect();
    if requested.is_empty() {
        return Ok(results);
    }
    let (ids, aliases): (Vec<_>, Vec<_>) = requested.into_iter().unzip();
    // Chat registers each local attachment under the exact room URI. The
    // alias alone does not establish a published attachment.
    let rows = sqlx::query_as::<_, (Uuid, bool)>(sqlx::AssertSqlSafe(format!(
        "SELECT matched.* FROM unnest($4::uuid[], $6::text[]) AS requested(id,uri)
         CROSS JOIN LATERAL (
            SELECT stored.id, coalesce(file.kind = 'image' AND lower(file.mime_type) LIKE 'image/%'
                       AND lower(stored.media_type) LIKE 'image/%',false)
            FROM public.messenger_files file
            JOIN public.messenger_message_files attachment ON attachment.file_id = file.id
            JOIN public.messenger_messages message ON message.id = attachment.message_id
            JOIN public.messenger_rooms room ON room.id = message.messenger_room_id
            JOIN public.file_agent_access rights ON rights.file_id=file.id AND rights.agent_id=$7 AND rights.in_chat
            JOIN public.file_aliases alias ON alias.uri = requested.uri AND alias.file_id = file.id
            JOIN public.files stored ON stored.id = alias.file_id AND stored.backend = 'disk'
                 AND stored.deleted_at IS NULL AND stored.purged_at IS NULL
            WHERE {VISIBLE_MESSAGES}
              AND room.external_id = $5
              AND file.id = requested.id AND file.connection_id = $2 AND file.deleted_at IS NULL
            ORDER BY message.journal_position LIMIT 1
            FOR SHARE OF message, attachment, file, alias, stored
         ) matched",
    )))
    .bind(room_id)
    .bind(target.connection_id)
    .bind(target.service_id)
    .bind(ids)
    .bind(&target.locator)
    .bind(aliases)
    .bind(agent_id)
    .fetch_all(&mut **db)
    .await
    .map_err(storage)?;
    let resolved: BTreeMap<_, _> = rows.into_iter().collect();
    for (index, locator, file, _) in references {
        if locator == target.locator {
            results[index] = resolved.get(&file).map(|&image| (file, image));
        }
    }
    Ok(results)
}

/// A tool running on behalf of the managed agent has no interactive role
/// switch. Require its owner's active default role and a published message.
#[cfg(target_os = "linux")]
pub(crate) async fn published_attachment(
    db: &mut Transaction<'_, Postgres>,
    agent: i32,
    requester: i32,
    uri: &str,
) -> Result<Option<(Uuid, String, String)>, InferenceError> {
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
    if lock_target(db, room, agent, requester, role, true).await?.is_none()
    {
        return Ok(None);
    }
    let Some(item) = files::attachment(db, room, file, requester, Some(agent), None)
        .await
        .map_err(storage)?
    else {
        return Ok(None);
    };
    if item.size < 0 {
        return Ok(None);
    }
    Ok(Some((file, item.sha256, item.mime_type)))
}

impl native_input::ConversationImage {
    /// Only the execution envelope requires an RFC 3986 authority. A colon in
    /// a Chat room locator is data, not a port separator. Keep the exact URI
    /// for the journal, access checks and model input.
    pub(crate) fn execution_uri(&self) -> Cow<'_, str> {
        match attachment_reference(&self.uri) {
            Some((locator, file)) if locator.contains(':') => {
                Cow::Owned(format!("chat://{}/{file}", locator.replace(':', "%3A")))
            }
            _ => Cow::Borrowed(&self.uri),
        }
    }
}

fn attachment_reference(uri: &str) -> Option<(&str, Uuid)> {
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
#[path = "tests/native_resources/mod.rs"]
mod tests;

#[cfg(test)]
#[path = "tests/support/native_resources/image_fixture.rs"]
pub(crate) mod image_fixture;

/// The room agent can publish files in visible text. Human messages must
/// explicitly attach them, even if the same URI appears in the text.
#[cfg(target_os = "linux")]
pub(crate) async fn preview_file_references(
    db: &mut Transaction<'_, Postgres>,
    room: Uuid,
    message: Uuid,
    agent: i32,
    requester: i32,
    role: i32,
) -> Result<Vec<String>, InferenceError> {
    let Some(target) = lock_target(db, room, agent, requester, role, true).await? else {
        return Ok(Vec::new());
    };
    let row = sqlx::query_as::<_, (bool, String, Option<serde_json::Value>)>(sqlx::AssertSqlSafe(format!(
        "SELECT message.direction='outbound', message.text,
                CASE WHEN message.metadata ? 'rust_chat_file'
                     THEN message.metadata->'chat_references' ELSE message.metadata->'resource_uris' END
         FROM public.messenger_messages message WHERE {VISIBLE_MESSAGES}
           AND message.id=$4 AND (
             (message.direction='inbound' AND message.requester_user_id=$5
              AND message.sender_messenger_user_id=$6)
             OR (message.direction='outbound' AND message.status IN ('accepted','sent')
                 AND message.sender_messenger_user_id=$7)
           ) FOR SHARE OF message"
    ))).bind(room).bind(target.connection_id).bind(target.service_id).bind(message)
        .bind(requester).bind(target.sender_id).bind(target.agent_identity)
        .fetch_optional(&mut **db).await.map_err(storage)?;
    let Some((outbound, text, attached)) = row else {
        return Ok(Vec::new());
    };
    Ok(super::native_history::repository::preview_references(
        outbound, if outbound { &text } else { "" }, attached,
    ))
}

/// Only the exact image explicitly attached to a live, visible inbound message
/// is previewable. A URI in human text grants no access to the named resource.
pub(crate) async fn published_image(
    db: &mut Transaction<'_, Postgres>,
    target: &native_input::Target,
    message: Uuid,
) -> Result<Option<Option<native_input::ConversationImage>>, sqlx::Error> {
    let row = sqlx::query_as::<_,(Option<serde_json::Value>,Option<serde_json::Value>)>(sqlx::AssertSqlSafe(format!(
        "SELECT CASE WHEN NOT (message.metadata ? 'rust_chat_file') THEN message.metadata->'resource_uris' END,
                CASE WHEN message.direction='inbound' AND message.requester_user_id=$5
                      AND message.sender_messenger_user_id=$6 THEN message.metadata->'rust_native_image' END
         FROM public.messenger_messages message WHERE {VISIBLE_MESSAGES}
           AND message.id=$4 FOR SHARE OF message"
    ))).bind(target.room_id).bind(target.connection_id).bind(target.service_id).bind(message).bind(target.requester).bind(target.sender_id)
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
