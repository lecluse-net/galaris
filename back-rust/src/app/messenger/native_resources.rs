//! Resolve a published local image for the authenticated authors of native Chat turns.

use sqlx::{Postgres, Transaction};
use uuid::Uuid;

use crate::{
    app::agent::{contracts::InferenceError, dialogue::lock_human_dialogue_for_role},
    core::authorize,
};

use super::{native_history::VISIBLE_MESSAGES, native_input};

/// Hold the authorizing rows through the caller's transaction and return the
/// managed storage identity. The caller supplies the room, receiving agent,
/// requester and selected role from the admitted Chat turn.
pub(crate) async fn resolve_chat_image(
    db: &mut Transaction<'_, Postgres>,
    room_id: Uuid,
    agent_id: i32,
    requester: i32,
    selected_role: i32,
    uri: &str,
) -> Result<Option<Uuid>, InferenceError> {
    let Some((locator, attachment_id)) = attachment_reference(uri) else {
        return Ok(None);
    };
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
        || !authorize::lock_any(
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

    // Chat registers the local Messenger attachment UUID under the exact
    // room URI. The alias alone does not establish a published attachment.
    sqlx::query_scalar(&format!(
        "SELECT stored.id
         FROM public.messenger_files file
         JOIN public.messenger_message_files attachment ON attachment.file_id = file.id
         JOIN public.messenger_messages message ON message.id = attachment.message_id
         JOIN public.messenger_rooms room ON room.id = message.messenger_room_id
         JOIN public.file_aliases alias ON alias.uri = $6 AND alias.file_id = file.id
         JOIN public.files stored ON stored.id = alias.file_id AND stored.backend = 'disk'
              AND stored.deleted_at IS NULL AND stored.purged_at IS NULL
              AND lower(stored.media_type) LIKE 'image/%'
         WHERE {VISIBLE_MESSAGES}
           AND room.external_id = $5
           AND file.id = $4 AND file.connection_id = $2 AND file.deleted_at IS NULL
           AND file.kind = 'image' AND lower(file.mime_type) LIKE 'image/%'
         ORDER BY message.journal_position LIMIT 1
         FOR SHARE OF message, attachment, file, alias, stored",
    ))
    .bind(room_id)
    .bind(target.connection_id)
    .bind(target.service_id)
    .bind(attachment_id)
    .bind(locator)
    .bind(uri)
    .fetch_optional(&mut **db)
    .await
    .map_err(storage)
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
