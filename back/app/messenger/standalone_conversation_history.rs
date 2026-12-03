//! Prove the closed portion of the contact-scoped Messenger session that the
//! native ordinary Chat can use. The room timeline is not this session.

use galaris_database::{Error, Postgres, Row, Transaction, query};

use crate::standalone_room_write::Target;

pub struct JournalMessage {
    pub id: String,
    pub text: String,
}

pub struct TopicRefusal {
    pub answer: JournalMessage,
    pub choice: String,
    /// The prompt has no Contact and is not part of this history. The caller
    /// can match its ID against the separate room transcript if needed.
    pub prompt: String,
}

pub enum Prior {
    Opening,
    OneReply {
        human: JournalMessage,
        assistant: JournalMessage,
        /// Conversation proves the durable input/output attachments and its
        /// original successful receipt. Metadata by itself is not a receipt.
        source_round: String,
        topic_refusal: Option<TopicRefusal>,
    },
}

pub struct ContactWindow {
    pub contact: String,
    pub anchor: JournalMessage,
    pub prior: Prior,
}

/// The caller has locked the real direct Chat target and authorized the
/// dialogue, and supplies the canonical round contact and its single input.
/// This locks the configured bounds and the exact message rows. A new
/// backdated observation cannot be fenced by row locks alone, so the caller
/// must bind the IDs/bytes and repeat this proof before submission/delivery.
/// No contact label, body, or foreign conversation is returned on divergence.
pub async fn prove(
    tx: &mut Transaction<'_, Postgres>,
    target: &Target,
    anchor_message_id: &str,
    round_contact_id: &str,
) -> Result<Option<ContactWindow>, Error> {
    if !target.active {
        return Ok(None);
    }
    let bounds = query(
        "SELECT name,value FROM public.params
         WHERE name IN ('MESSENGER_SESSION_MAX_CHARS','MESSENGER_SESSION_MAX_MESSAGES')
         ORDER BY name FOR SHARE",
    )
    .fetch_all(&mut **tx)
    .await?;
    let mut messages = None;
    let mut characters = None;
    for row in bounds {
        let value: Option<&str> = row.try_get("value")?;
        let parsed = value.and_then(|value| value.trim().parse::<usize>().ok());
        match row.try_get::<&str, _>("name")? {
            "MESSENGER_SESSION_MAX_MESSAGES" => messages = parsed.filter(|n| (1..=500).contains(n)),
            "MESSENGER_SESSION_MAX_CHARS" => {
                characters = parsed.filter(|n| (1_000..=500_000).contains(n))
            }
            _ => {}
        }
    }
    let (Some(messages), Some(characters)) = (messages, characters) else {
        return Ok(None);
    };

    let rows = query(CONTACT_HISTORY)
        .bind(anchor_message_id)
        .bind(round_contact_id)
        .bind(&target.room)
        .bind(target.connection)
        .bind(target.service)
        .bind(target.requester)
        .bind(&target.human_id)
        .bind(&target.human_external)
        .bind(&target.recipient_id)
        .bind(target.agent)
        .bind(&target.room_locator)
        .fetch_all(&mut **tx)
        .await?;
    let Some(anchor) = rows.first() else {
        return Ok(None);
    };
    let cursor = JournalMessage {
        id: anchor.try_get("anchor_id")?,
        text: anchor.try_get("anchor_text")?,
    };
    let remote: &str = anchor.try_get("anchor_remote")?;
    let prior = match rows.as_slice() {
        [empty] if empty.try_get::<Option<&str>, _>("prior_id")?.is_none() => Prior::Opening,
        [human, assistant, tail @ ..] if tail.len() <= 1 && messages >= rows.len() => {
            let Some(human_text) = human.try_get::<Option<String>, _>("human_text")? else {
                return Ok(None);
            };
            let Some(ai_text) = assistant.try_get::<Option<String>, _>("assistant_text")? else {
                return Ok(None);
            };
            let Some(source_round) = assistant.try_get::<Option<String>, _>("source_round")? else {
                return Ok(None);
            };
            let human_id: String = human.try_get("prior_id")?;
            let ai_id: String = assistant.try_get("prior_id")?;
            let human_remote: &str = human.try_get("prior_remote")?;
            let ai_remote: &str = assistant.try_get("prior_remote")?;
            if human_text.chars().count() + ai_text.chars().count() > characters
                || assistant.try_get::<Option<&str>, _>("prior_reply")? != Some(human_remote)
                // Session exclusions compare both journal and remote IDs.
                || [human_id.as_str(), ai_id.as_str(), human_remote, ai_remote]
                    .iter().any(|id| *id == remote || *id == cursor.id.as_str())
            {
                return Ok(None);
            }
            let topic_refusal = if let [row] = tail {
                let Some(text) = row.try_get::<Option<String>, _>("refusal_text")? else {
                    return Ok(None);
                };
                let id: String = row.try_get("prior_id")?;
                let refusal_remote: &str = row.try_get("prior_remote")?;
                if [id.as_str(), refusal_remote]
                    .iter()
                    .any(|id| *id == remote || *id == cursor.id.as_str())
                    || human_text.chars().count() + ai_text.chars().count() + text.chars().count()
                        > characters
                {
                    return Ok(None);
                }
                let Some(approval) = query(TOPIC_REFUSAL)
                    .bind(&id)
                    .bind(&human_id)
                    .bind(human_remote)
                    .bind(&target.room)
                    .bind(target.connection)
                    .bind(target.service)
                    .bind(target.agent)
                    .bind(&target.human_external)
                    .bind(&target.recipient_id)
                    .fetch_optional(&mut **tx)
                    .await?
                else {
                    return Ok(None);
                };
                Some(TopicRefusal {
                    answer: JournalMessage { id, text },
                    choice: approval.try_get("choice")?,
                    prompt: approval.try_get("prompt")?,
                })
            } else {
                None
            };
            Prior::OneReply {
                human: JournalMessage {
                    id: human_id,
                    text: human_text,
                },
                assistant: JournalMessage {
                    id: ai_id,
                    text: ai_text,
                },
                source_round,
                topic_refusal,
            }
        }
        _ => return Ok(None),
    };
    Ok(Some(ContactWindow {
        contact: round_contact_id.to_owned(),
        anchor: cursor,
        prior,
    }))
}

// Use the historical Contact-wide cursor before whitelisting the same-room
// two-message result. Filtering by room, transport or status in the lateral
// query would silently remove evidence the historical provider could see.
// Only exact canonical actors and plain messages make it through projection.
const CONTACT_HISTORY: &str = "
WITH anchor AS MATERIALIZED (
    SELECT m.id, m.remote_message_id, m.contact_memory_item_id, m.text, m.created_at, m.journal_position
    FROM public.messenger_messages m
    WHERE m.id=$1::text::uuid AND m.contact_memory_item_id=$2::text::uuid
      AND m.messenger_room_id=$3::text::uuid AND m.connection_id=$4 AND m.service_id=$5
      AND m.requester_user_id=$6 AND m.sender_messenger_user_id=$7::text::uuid
      AND m.messenger_user_id=$7::text::uuid AND m.user_id=$8 AND m.room_id=$11
      AND m.direction='inbound' AND m.platform='internal' AND m.status='admitted'
      AND m.deleted_at IS NULL AND m.journal_position IS NOT NULL AND m.reply_to IS NULL
      AND btrim(m.text)<>'' AND octet_length(m.text)<=65536
      AND m.attachments='[]'::jsonb AND NOT EXISTS (
          SELECT FROM public.messenger_message_files f WHERE f.message_id=m.id
      )
      AND coalesce(m.metadata->'resource_uris','[]'::jsonb)='[]'::jsonb
      AND NOT m.metadata ?| ARRAY['displayed_document_uri','document_focus','repository_context',
                                    'process_editor_context','chat_editor_tool_surface','chat_desktop_screen_source',
                                    'task_requested','task_reasoning_effort','conversation_audio_transcripts']
      AND m.metadata->'chat_expected_deep' IS DISTINCT FROM 'true'::jsonb
    FOR SHARE OF m
)
SELECT a.id::text AS anchor_id,a.remote_message_id AS anchor_remote,a.text AS anchor_text,
       p.id::text AS prior_id,p.remote_message_id AS prior_remote,p.reply_to AS prior_reply,
       CASE WHEN p.plain AND p.direction='inbound' AND p.status='admitted'
                  AND p.requester_user_id=$6 AND p.sender_messenger_user_id=$7::text::uuid
                  AND p.reply_to IS NULL THEN p.text END AS human_text,
       CASE WHEN p.plain AND p.direction='outbound' AND p.status IN ('accepted','sent')
                  AND p.sender_messenger_user_id=$9::text::uuid AND p.metadata->>'sender_agent_id'=$10::integer::text
                  AND NOT p.metadata ? 'conversation_output_pending' THEN p.text END AS assistant_text,
       CASE WHEN p.plain AND p.direction='inbound' AND p.status='admitted'
                  AND p.requester_user_id=$6 AND p.sender_messenger_user_id=$7::text::uuid
                  AND p.reply_to IS NOT NULL AND p.metadata->>'selected_option_id'='reject'
                  THEN p.text END AS refusal_text,
       CASE WHEN pg_input_is_valid(p.metadata->>'conversation_round_id','uuid')
                 THEN (p.metadata->>'conversation_round_id')::uuid::text END AS source_round
FROM anchor a
LEFT JOIN LATERAL (
    SELECT j.id,j.remote_message_id,j.reply_to,j.text,j.status,j.direction,j.created_at,j.journal_position,
           j.requester_user_id,j.sender_messenger_user_id,j.metadata,
           (j.messenger_room_id=$3::text::uuid AND j.connection_id=$4 AND j.service_id=$5
           AND j.messenger_user_id=$7::text::uuid AND j.user_id=$8 AND j.room_id=$11
           AND j.platform='internal' AND j.journal_position IS NOT NULL
           AND btrim(j.text)<>'' AND octet_length(j.text)<=65536 AND j.attachments='[]'::jsonb
           AND NOT EXISTS (SELECT FROM public.messenger_message_files f WHERE f.message_id=j.id)
           AND coalesce(j.metadata->'resource_uris','[]'::jsonb)='[]'::jsonb
           AND NOT j.metadata ?| ARRAY['displayed_document_uri','document_focus','repository_context',
                                        'process_editor_context','chat_editor_tool_surface','chat_desktop_screen_source',
                                        'task_requested','task_reasoning_effort','conversation_audio_transcripts']
           AND j.metadata->'chat_expected_deep' IS DISTINCT FROM 'true'::jsonb) AS plain
    FROM public.messenger_messages j
    WHERE j.contact_memory_item_id=a.contact_memory_item_id AND j.deleted_at IS NULL
      AND (j.created_at<a.created_at OR (j.created_at=a.created_at AND j.journal_position<a.journal_position))
    ORDER BY j.created_at DESC,j.journal_position DESC
    LIMIT 4
    FOR SHARE OF j
) p ON true
ORDER BY p.created_at,p.journal_position";

// The historical session did not omit control responses. It included this
// actual human refusal, while the separate outbound prompt had no Contact.
// Only its durable owner-scoped resolution identifies the exception.
const TOPIC_REFUSAL: &str = "
SELECT c.id::text AS choice, p.id::text AS prompt
FROM public.messenger_messages a
JOIN public.messenger_interactions c
  ON a.remote_message_id='interaction:'||c.id::text||':answer'
 AND c.reference=a.metadata->>'interaction_reference'
JOIN public.messenger_messages p ON p.id::text=c.prompt_message_id
WHERE a.id=$1::text::uuid AND c.kind='topic_creation_approval' AND c.status='RESOLVED'
  AND c.resolved_at IS NOT NULL AND c.processing_token IS NULL AND c.processing_expires_at IS NULL
  AND c.agent_id=$7 AND c.user_id=$8 AND c.connection_id=$5 AND c.service_id=$6 AND c.room_id=$4
  AND c.resolution->>'interaction_id'=c.id::text
  AND c.resolution->>'kind'=c.kind AND c.resolution->>'option_id'='reject'
  AND c.options @> '[{\"id\":\"reject\"}]'::jsonb
  AND c.metadata->>'subject_kind'='message' AND c.metadata->>'subject_id'=$2
  AND p.platform='internal' AND p.direction='outbound' AND p.status IN ('accepted','sent')
  AND p.messenger_room_id=$4::text::uuid AND p.connection_id=$5 AND p.service_id=$6
  AND p.sender_messenger_user_id=$9::text::uuid
  AND p.reply_to=$3 AND a.reply_to=p.remote_message_id
  AND p.contact_memory_item_id IS NULL AND p.deleted_at IS NULL
  AND NOT p.metadata ? 'conversation_output_pending'
  AND (p.created_at<a.created_at OR (p.created_at=a.created_at AND p.journal_position<a.journal_position))
FOR SHARE OF c,p";

#[cfg(test)]
#[path = "standalone_conversation_history_tests.rs"]
mod postgres_tests;
