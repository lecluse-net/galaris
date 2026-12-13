//! Journal a native Chat reply inside the conversation owner's transaction.

use serde_json::{Value, json};
use sqlx::{FromRow, Postgres, Transaction};
use uuid::Uuid;

use crate::app::harness::contracts::InferenceError;

#[derive(Clone, Copy)]
pub(crate) enum ReplySource<'a> {
    Tool {
        work: Uuid,
        attempt: Uuid,
        operation: Uuid,
    },
    Clarification {
        id: Uuid,
    },
    Round {
        id: Uuid,
        contact_id: Option<Uuid>,
    },
    Deep {
        session_id: Uuid,
        submission_id: Uuid,
    },
    Work {
        link_id: Uuid,
        round_id: Uuid,
        work_id: Uuid,
        attempt_count: i32,
    },
    Process {
        link_id: Uuid,
        round_id: Uuid,
        run_id: Uuid,
        resources: &'a [String],
    },
}

pub(crate) struct Reply<'a> {
    pub room_id: Uuid,
    pub agent_id: i32,
    pub anchor_id: Uuid,
    pub text: &'a str,
    pub source: ReplySource<'a>,
}

// Keep the storage namespace so an upgrade cannot redeliver old outcomes.
pub(crate) fn work_reply_remote_id(link_id: Uuid, attempt_count: i32) -> String {
    format!("standalone-task:{link_id}:{attempt_count}")
}

#[derive(FromRow)]
struct Context {
    connection_id: i32,
    service_id: i32,
    room_locator: String,
    sender_id: Uuid,
    sender_external: String,
    sender_name: String,
    recipient_id: Uuid,
    recipient_external: String,
    recipient_name: String,
    anchor_remote: String,
    contact_id: Option<Uuid>,
    recipient_user: i32,
    topic_id: Option<Uuid>,
    topic_overridden: bool,
    channel_global: Option<String>,
    channel_forced: Option<String>,
    channel_default: Option<String>,
}

/// Native message admission and reply use the same room lock. This keeps the
/// decision to publish a reply ordered with the next admitted input.
pub(crate) async fn lock_text_room(
    transaction: &mut Transaction<'_, Postgres>,
    room_id: Uuid,
) -> Result<bool, InferenceError> {
    Ok(sqlx::query_scalar::<_, bool>(
        "SELECT true FROM public.messenger_rooms r
         JOIN public.connections c ON c.id = r.connection_id AND c.active
         JOIN public.services s ON s.id = c.service_id AND s.code = 'chat'
         WHERE r.id = $1 AND r.deleted_at IS NULL AND r.conversation_type = 'text' AND r.kind = 'direct'
         FOR NO KEY UPDATE OF r",
    )
    .bind(room_id)
    .fetch_optional(&mut **transaction)
    .await
    .map_err(|_| InferenceError::Storage)?
    .unwrap_or(false))
}

/// Use the actual inbound message, active Chat connection and room membership
/// for the sender and recipient. The accepted local message is the delivery
/// receipt, and becomes visible in the same commit as the owner's output link.
pub(crate) async fn publish_reply(
    transaction: &mut Transaction<'_, Postgres>,
    reply: Reply<'_>,
) -> Result<Uuid, InferenceError> {
    let channels = sqlx::query_scalar::<_, Option<String>>(
        "SELECT value FROM public.params WHERE name = 'MESSENGER_ENABLED_CHANNELS' FOR SHARE",
    )
    .fetch_optional(&mut **transaction)
    .await
    .map_err(|_| InferenceError::Storage)?
    .flatten();
    if !native_channel_enabled(channels.as_deref()) {
        return Err(InferenceError::Forbidden);
    }
    let context = sqlx::query_as::<_, Context>(
        "SELECT c.id AS connection_id, s.id AS service_id, r.external_id AS room_locator,
                sender.id AS sender_id, sender.external_id AS sender_external, sender.display_name AS sender_name,
                recipient.id AS recipient_id, recipient.external_id AS recipient_external,
                recipient.display_name AS recipient_name, anchor.remote_message_id AS anchor_remote,
                anchor.topic_id, anchor.topic_overridden, anchor.contact_memory_item_id AS contact_id,
                recipient.galaris_user_id AS recipient_user,
                s.global_params->'chat.channel_enabled'->>'value' AS channel_global,
                s.global_params->'chat.channel_enabled'->>'forced' AS channel_forced,
                s.connection_schema->'params'->'chat.channel_enabled'->>'default' AS channel_default
         FROM public.messenger_rooms r
         JOIN public.connections c ON c.id = r.connection_id AND c.active AND c.agent_id = $3
         JOIN public.services s ON s.id = c.service_id AND s.code = 'chat'
         JOIN public.messenger_messages anchor ON anchor.id = $2 AND anchor.messenger_room_id = r.id
              AND anchor.connection_id = c.id AND anchor.service_id = s.id
              AND anchor.platform = 'internal' AND anchor.direction = 'inbound'
              AND anchor.status = 'admitted' AND anchor.deleted_at IS NULL
         JOIN public.messenger_users sender ON sender.service_id = s.id AND sender.agent_id = c.agent_id
              AND sender.is_ai AND sender.deleted_at IS NULL
         JOIN public.messenger_room_users sender_member ON sender_member.room_id = r.id AND sender_member.user_id = sender.id
         JOIN public.messenger_users recipient ON recipient.service_id = s.id AND recipient.external_id = anchor.user_id
              AND NOT recipient.is_ai AND recipient.agent_id IS NULL AND recipient.galaris_user_id IS NOT NULL
              AND recipient.deleted_at IS NULL
              AND (anchor.messenger_user_id IS NULL OR anchor.messenger_user_id = recipient.id)
              AND (anchor.sender_messenger_user_id IS NULL OR anchor.sender_messenger_user_id = recipient.id)
         JOIN public.messenger_room_users recipient_member ON recipient_member.room_id = r.id
              AND recipient_member.user_id = recipient.id
         WHERE r.id = $1 AND r.deleted_at IS NULL AND r.conversation_type = 'text' AND r.kind = 'direct'
           AND NOT EXISTS (
               SELECT 1 FROM public.messenger_room_users other_member
               WHERE other_member.room_id = r.id AND other_member.user_id NOT IN (sender.id, recipient.id)
           )
         FOR SHARE OF c, s, anchor, sender, sender_member, recipient, recipient_member",
    )
    .bind(reply.room_id)
    .bind(reply.anchor_id)
    .bind(reply.agent_id)
    .fetch_optional(&mut **transaction)
    .await
    .map_err(|_| InferenceError::Storage)?
    .ok_or(InferenceError::Forbidden)?;

    let local = sqlx::query_scalar::<_, Option<String>>(
        "SELECT param_value FROM public.connection_params
         WHERE connection_id = $1 AND param_name = 'chat.channel_enabled' FOR SHARE",
    )
    .bind(context.connection_id)
    .fetch_optional(&mut **transaction)
    .await
    .map_err(|_| InferenceError::Storage)?
    .flatten();
    let global = context
        .channel_global
        .as_deref()
        .filter(|value| !value.is_empty());
    let enabled = if context.channel_forced.as_deref() == Some("true") && global.is_some() {
        global
    } else {
        local
            .as_deref()
            .filter(|value| !value.is_empty())
            .or(global)
            .or(context
                .channel_default
                .as_deref()
                .filter(|value| !value.is_empty()))
    }
    .unwrap_or("true");
    if !(enabled.eq_ignore_ascii_case("true") || enabled == "1") {
        return Err(InferenceError::Forbidden);
    }

    commit_reply(transaction, reply, context, false).await
}

/// A tool may address an existing private room before its first inbound
/// text. Resolve both identities from the locked membership in that case.
pub(crate) async fn publish_tool(
    transaction: &mut Transaction<'_, Postgres>,
    reply: Reply<'_>,
    target: &super::native_input::Target,
    verify_only: bool,
) -> Result<Uuid, InferenceError> {
    if !matches!(reply.source, ReplySource::Tool { .. })
        || target.room_id != reply.room_id
        || target.agent_id != reply.agent_id
    {
        return Err(InferenceError::Forbidden);
    }
    let (human, agent) = target.speakers();
    let context = Context {
        connection_id: target.connection_id,
        service_id: target.service_id,
        room_locator: target.locator.clone(),
        sender_id: target.agent_identity,
        sender_external: format!("agent:{}", target.agent_id),
        sender_name: agent.into(),
        recipient_id: target.sender_id,
        recipient_external: format!("user:{}", target.requester),
        recipient_name: human.into(),
        anchor_remote: String::new(),
        recipient_user: target.requester,
        contact_id: super::native_input::chat_contact(
            transaction,
            target.agent_id,
            target.requester,
        )
        .await?,
        topic_id: target.topic_id,
        topic_overridden: false,
        channel_global: None,
        channel_forced: None,
        channel_default: None,
    };
    commit_reply(transaction, reply, context, verify_only).await
}

async fn commit_reply(
    transaction: &mut Transaction<'_, Postgres>,
    reply: Reply<'_>,
    context: Context,
    verify_only: bool,
) -> Result<Uuid, InferenceError> {
    let mut metadata = json!({
        "sender_id": context.sender_external, "sender_display_name": context.sender_name,
        "sender_agent_id": reply.agent_id, "sender_is_ai": true, "sender_profile": {},
        "recipient_id": context.recipient_external, "recipient_display_name": context.recipient_name,
        "recipient_agent_id": null, "recipient_is_ai": false,
    });
    let (remote_id, reply_to, contact_id) = match reply.source {
        ReplySource::Tool {
            work,
            attempt,
            operation,
        } => {
            metadata["work_id"] = json!(work);
            metadata["work_attempt_id"] = json!(attempt);
            metadata["native_messenger_tool"] = json!(operation);
            (format!("standalone-tool:{operation}"), None, None)
        }
        ReplySource::Clarification { id } => {
            metadata["native_clarification"] = json!(id);
            (
                format!("standalone-clarification:{id}"),
                Some(&context.anchor_remote),
                None,
            )
        }
        ReplySource::Round { id, contact_id } => {
            metadata["conversation_round_id"] = json!(id);
            (format!("standalone-round:{id}"), None, contact_id)
        }
        ReplySource::Deep {
            session_id,
            submission_id,
        } => {
            metadata["deep_session"] = json!(session_id);
            metadata["deep_submission"] = json!(submission_id);
            (
                format!("standalone-deep:{submission_id}"),
                Some(&context.anchor_remote),
                None,
            )
        }
        ReplySource::Work {
            link_id,
            round_id,
            work_id,
            attempt_count,
        } => {
            metadata["conversation_round_id"] = json!(round_id);
            metadata["conversation_work_link_id"] = json!(link_id);
            metadata["work_id"] = json!(work_id);
            metadata["work_attempt_count"] = json!(attempt_count);
            (work_reply_remote_id(link_id, attempt_count), None, None)
        }
        ReplySource::Process {
            link_id,
            round_id,
            run_id,
            resources,
        } => {
            metadata["conversation_round_id"] = json!(round_id);
            metadata["conversation_process_link_id"] = json!(link_id);
            metadata["process_run_id"] = json!(run_id);
            if !resources.is_empty() {
                metadata["resource_uris"] = json!(resources);
            }
            (format!("standalone-process:{link_id}"), None, None)
        }
    };
    if let (Some(round), Some(anchor)) = (contact_id, context.contact_id)
        && round != anchor
    {
        return Err(InferenceError::Forbidden);
    }
    let contact_id = contact_id.or(context.contact_id);
    if let Some(contact) = contact_id
        && !matches!(reply.source, ReplySource::Tool { .. })
        && !crate::app::contact::reference::matches_chat_identity(
            transaction,
            reply.agent_id,
            context.recipient_user,
            contact,
        )
        .await
        .map_err(|_| InferenceError::Storage)?
    {
        return Err(InferenceError::Forbidden);
    }
    let message: Option<Uuid> = if verify_only {
        None
    } else {
        sqlx::query_scalar(
        "INSERT INTO public.messenger_messages (
             id, connection_id, service_id, platform, remote_message_id, direction, messenger_room_id,
             messenger_user_id, sender_messenger_user_id, room_id, user_id, text, reply_to, status,
             metadata, topic_id, topic_overridden, contact_memory_item_id
         ) VALUES (gen_random_uuid(), $1, $2, 'internal', $3, 'outbound', $4, $5, $6, $7, $8,
                   $9, $10, 'accepted', $11, $12, $13, $14)
         ON CONFLICT (connection_id, remote_message_id, direction) DO NOTHING
         RETURNING id",
    )
    .bind(context.connection_id)
    .bind(context.service_id)
    .bind(&remote_id)
    .bind(reply.room_id)
    .bind(context.recipient_id)
    .bind(context.sender_id)
    .bind(&context.room_locator)
    .bind(&context.recipient_external)
    .bind(reply.text)
    .bind(reply_to)
    .bind(&metadata)
    .bind(context.topic_id)
    .bind(context.topic_overridden)
    .bind(contact_id)
    .fetch_optional(&mut **transaction)
    .await
    .map_err(|_| InferenceError::Storage)?
    };
    if let Some(message) = message {
        sqlx::query(
            "UPDATE public.messenger_rooms SET updated_at = clock_timestamp() WHERE id = $1",
        )
        .bind(reply.room_id)
        .execute(&mut **transaction)
        .await
        .map_err(|_| InferenceError::Storage)?;
        super::notify_message(transaction, reply.room_id, message, true)
            .await
            .map_err(|_| InferenceError::Storage)?;
        return Ok(message);
    }

    // On identity collision, only an exact accepted reply is a valid receipt.
    // A conflicting message or a withdrawn reply can never authorize delivery.
    // Old Work receipts used Task keys. Normalize only this receipt identity,
    // including partially migrated rows, with current keys taking precedence.
    sqlx::query_scalar(
        "SELECT id FROM public.messenger_messages
         WHERE connection_id = $1 AND remote_message_id = $2 AND direction = 'outbound'
           AND platform = 'internal' AND service_id = $3 AND messenger_room_id = $4
           AND messenger_user_id = $5 AND sender_messenger_user_id = $6
           AND text = $7 AND reply_to IS NOT DISTINCT FROM $8
           AND contact_memory_item_id IS NOT DISTINCT FROM $12
           AND (CASE WHEN $10 THEN metadata || jsonb_build_object(
               'conversation_work_link_id', coalesce(metadata->'conversation_work_link_id', metadata->'conversation_task_link_id'),
               'work_id', coalesce(metadata->'work_id', metadata->'task_id'),
               'work_attempt_count', coalesce(metadata->'work_attempt_count', metadata->'task_attempt_count')
             ) ELSE metadata END) @> $9
           AND (NOT $11 OR (metadata->'resource_uris') IS NOT DISTINCT FROM ($9::jsonb->'resource_uris'))
           AND status = 'accepted' AND deleted_at IS NULL
         FOR SHARE",
    )
    .bind(context.connection_id)
    .bind(remote_id)
    .bind(context.service_id)
    .bind(reply.room_id)
    .bind(context.recipient_id)
    .bind(context.sender_id)
    .bind(reply.text)
    .bind(reply_to)
    .bind(metadata)
    .bind(matches!(reply.source, ReplySource::Work { .. }))
    .bind(matches!(reply.source, ReplySource::Process { .. }))
    .bind(contact_id)
    .fetch_optional(&mut **transaction)
    .await
    .map_err(|_| InferenceError::Storage)?
    .ok_or(InferenceError::Forbidden)
}

pub(crate) fn native_channel_enabled(value: Option<&str>) -> bool {
    value.is_none_or(|value| {
        serde_json::from_str::<Vec<Value>>(value).is_ok_and(|channels| {
            channels
                .iter()
                .any(|channel| channel.as_str() == Some("internal"))
        })
    })
}
