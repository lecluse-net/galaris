//! Bounded, attributable input for explicit memory extraction. No pending
//! message or external bridge observation is implicitly a direct Chat.
use super::Tx;
use crate::{
    app::{harness::contracts::InferenceError, messenger::native_input},
    core::editorial::redact_secrets,
};
use serde_json::Value;
use uuid::Uuid;
const INVALID: InferenceError =
    InferenceError::InvalidRequest("Use a nonempty direct conversation and a short label.");

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Arguments {
    room_id: String,
    limit: Option<i64>,
    title: Option<String>,
}

pub(crate) struct Source {
    pub room: String,
    pub title: String,
    pub transcript: String,
    pub count: usize,
    pub truncated: bool,
    pub messages: Vec<Uuid>,
    pub room_uuid: Uuid,
    pub contact: Option<Uuid>,
}

/// Suppress discovery without a personal Chat. The exact room, channel,
/// participants and message ownership are locked again when it is used.
pub(crate) async fn available(
    tx: &mut Tx<'_>,
    agent: i32,
    requester: i32,
) -> Result<bool, InferenceError> {
    if !native_input::channel_enabled(tx)
        .await
        .map_err(|_| InferenceError::Storage)?
    {
        return Ok(false);
    }
    let account = sqlx::query_as::<_, (i32, i32)>(
        "SELECT c.id,c.service_id FROM public.connections c
        JOIN public.services s ON s.id=c.service_id AND s.code='chat'
        WHERE c.active AND c.agent_id=$1 AND EXISTS(
            SELECT 1 FROM public.messenger_rooms r
            JOIN public.messenger_room_users m ON m.room_id=r.id AND m.role='owner'
            JOIN public.messenger_users u ON u.id=m.user_id AND u.service_id=s.id
              AND u.galaris_user_id=$2 AND u.deleted_at IS NULL
            WHERE r.connection_id=c.id AND r.kind='direct' AND r.conversation_type='text'
              AND r.deleted_at IS NULL)
        LIMIT 1 FOR SHARE OF c,s",
    )
    .bind(agent)
    .bind(requester)
    .fetch_optional(&mut **tx)
    .await
    .map_err(|_| InferenceError::Storage)?;
    let Some((connection, service)) = account else {
        return Ok(false);
    };
    native_input::connection_channel_enabled(tx, service, connection)
        .await
        .map_err(|_| InferenceError::Storage)
}

pub(crate) async fn load(
    tx: &mut Tx<'_>,
    agent: i32,
    (requester, connection, contact): (i32, i32, Option<Uuid>),
    work: Uuid,
    args: Value,
    french: bool,
) -> Result<Source, InferenceError> {
    let args: Arguments = serde_json::from_value(args).map_err(|_| INVALID)?;
    let room = args.room_id.trim();
    let title = match args.title.as_deref().unwrap_or("").trim() {
        "" | "Conversation summary" if french => "Résumé de la conversation",
        "" => "Conversation summary",
        other => other,
    };
    if room.is_empty()
        || room.len() > 500
        || room.contains('\0')
        || title.chars().count() > 500
        || title.contains('\0')
        || !crate::core::editorial::safe_text(title)
        || !crate::core::editorial::safe_text(room)
    {
        return Err(INVALID);
    }
    let limit = args.limit.filter(|n| *n != 0).unwrap_or(80).clamp(1, 200);
    let room_ids = sqlx::query_scalar::<_, Uuid>(
        "SELECT r.id FROM public.messenger_rooms r
        JOIN public.connections c ON c.id=r.connection_id AND c.active AND c.agent_id=$1
        JOIN public.services s ON s.id=c.service_id AND s.code='chat'
        WHERE r.deleted_at IS NULL AND (r.external_id=$2 OR r.id::text=$2) LIMIT 2",
    )
    .bind(agent)
    .bind(room)
    .fetch_all(&mut **tx)
    .await
    .map_err(|_| InferenceError::Storage)?;
    let [id] = room_ids.as_slice() else {
        return Err(InferenceError::Forbidden);
    };
    let target = native_input::lock_target(tx, *id, requester)
        .await?
        .filter(|t| t.agent_id == agent && t.connection_id == connection)
        .ok_or(InferenceError::Forbidden)?;
    if !native_input::channel_enabled(tx)
        .await
        .map_err(|_| InferenceError::Storage)?
        || !native_input::target_enabled(tx, &target)
            .await
            .map_err(|_| InferenceError::Storage)?
    {
        return Err(InferenceError::Forbidden);
    }
    if let Some(contact) = contact {
        let pinned = sqlx::query_scalar::<_,bool>(
            "SELECT EXISTS(SELECT FROM public.work WHERE id=$1 AND agent_id=$2 AND contact_memory_item_id=$3
              AND (message_group_id IS NULL OR message_group_id=$4) AND deleted_at IS NULL FOR SHARE)")
            .bind(work).bind(agent).bind(contact).bind(id.to_string())
            .fetch_one(&mut **tx).await.map_err(|_| InferenceError::Storage)?;
        if !pinned {
            return Err(InferenceError::Forbidden);
        }
    }
    let rows=sqlx::query_as::<_,(Uuid,String,String,Option<Uuid>)>("SELECT m.id,m.direction,right(btrim(m.text),32001),m.contact_memory_item_id
        FROM public.messenger_messages m WHERE m.messenger_room_id=$1 AND m.connection_id=$2 AND m.service_id=$3
          AND m.platform='internal' AND m.deleted_at IS NULL AND m.text<>''
          AND m.metadata->'conversation_output_pending' IS DISTINCT FROM 'true'::jsonb
          AND ((m.direction='inbound' AND m.status='admitted' AND m.sender_messenger_user_id=$4)
            OR (m.direction='outbound' AND m.status IN ('accepted','sent') AND m.sender_messenger_user_id=$5))
          AND NOT EXISTS (SELECT FROM public.deep_submissions d WHERE d.message_id=m.id AND d.state='toggle')
        ORDER BY m.journal_position DESC LIMIT $6 FOR SHARE OF m")
        .bind(target.room_id).bind(target.connection_id).bind(target.service_id)
        .bind(target.sender_id).bind(target.agent_identity).bind(limit).fetch_all(&mut **tx).await.map_err(|_|InferenceError::Storage)?;
    let mut messages = Vec::new();
    let mut lines = Vec::new();
    let (human, assistant) = target.speakers();
    let mut size = 0;
    for (id, direction, text, message_contact) in rows {
        if let (Some(expected), Some(actual)) = (contact, message_contact)
            && expected != actual
        {
            return Err(InferenceError::Forbidden);
        }
        let text = native_input::visible_message_text(&text);
        if text.trim().is_empty() {
            continue;
        }
        messages.push(id);
        if size > 32000 {
            continue;
        }
        let name = if direction == "inbound" {
            human
        } else {
            assistant
        };
        let line = format!("{name}: {}", text.trim());
        size += line.chars().count() + usize::from(!lines.is_empty());
        lines.push(line);
    }
    if lines.is_empty() {
        return Err(INVALID);
    }
    lines.reverse();
    let text = lines.join("\n");
    let safe = redact_secrets(&text).ok_or(INVALID)?;
    let transcript = safe
        .chars()
        .skip(safe.chars().count().saturating_sub(32000))
        .collect();
    Ok(Source {
        room: room.to_owned(),
        title: redact_secrets(title).ok_or(INVALID)?,
        transcript,
        count: messages.len(),
        truncated: size > 32000,
        messages,
        room_uuid: *id,
        contact,
    })
}
