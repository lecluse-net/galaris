//! One startup pass over native journal entries left by the former two-commit writer.
//! Modern Chat creates the input and the conversation in one transaction.
use super::*;
use crate::app::{
    agent::dialogue::lock_human_dialogue_for_role,
    conversation::{
        deep_text_admission as deep,
        text_admission::{self, TextRejection, Turn},
    },
    llm::store::InferenceStore,
};
use crate::core::params::crypto::Encryption;
use sqlx::{Acquire, PgPool};

pub(crate) async fn reconcile_internal_admissions(
    pool: &PgPool,
    encryption: Option<&Encryption>,
) -> Result<usize, sqlx::Error> {
    let pending = sqlx::query_scalar::<_, Uuid>(
        "SELECT id FROM public.messenger_messages WHERE platform='internal' AND direction='inbound'
         AND status IN ('received','failed') AND deleted_at IS NULL
         ORDER BY created_at,id LIMIT 500",
    )
    .fetch_all(pool)
    .await?;
    let store = InferenceStore::new(pool.clone());
    let mut count = 0;
    for id in pending {
        let mut db = pool.begin().await?;
        let recovered = recover(&mut db, &store, id, encryption).await?;
        db.commit().await?;
        count += usize::from(recovered);
    }
    Ok(count)
}

async fn recover(
    db: &mut Tx<'_>,
    store: &InferenceStore,
    id: Uuid,
    encryption: Option<&Encryption>,
) -> Result<bool, sqlx::Error> {
    let mut attempt = db.begin().await?;
    match retry(&mut attempt, store, id, encryption).await {
        Ok(recovered) => {
            attempt.commit().await?;
            Ok(recovered)
        }
        Err(reason) => {
            // Never retain an incomplete round, admission marker or inference.
            attempt.rollback().await?;
            let error = match reason {
                TextRejection::Storage(_) | TextRejection::Inference(InferenceError::Storage) => {
                    "StorageError"
                }
                TextRejection::Busy => "ConversationBusy",
                TextRejection::ModelUnavailable => "ModelUnavailable",
                TextRejection::ModeChanged(_) => "ModeChanged",
                TextRejection::Inference(_) => "AdmissionDenied",
                TextRejection::Unsupported => "UnsupportedAdmission",
            };
            sqlx::query(
                "UPDATE public.messenger_messages SET status='failed',last_error=$2
                WHERE id=$1 AND platform='internal' AND direction='inbound'
                AND status IN ('received','failed') AND deleted_at IS NULL",
            )
            .bind(id)
            .bind(error)
            .execute(&mut **db)
            .await?;
            tracing::warn!(%id,error,"Internal Chat admission deferred");
            Ok(false)
        }
    }
}

async fn retry(
    db: &mut Tx<'_>,
    store: &InferenceStore,
    id: Uuid,
    encryption: Option<&Encryption>,
) -> Result<bool, TextRejection> {
    // Follow the normal writer's room-before-input ordering. Recheck all
    // mutable values after waiting for the lock, including the terminal status.
    let room=sqlx::query_scalar::<_,Uuid>(
        "SELECT r.id FROM public.messenger_rooms r JOIN public.messenger_messages m ON m.messenger_room_id=r.id
         WHERE m.id=$1 AND m.direction='inbound' AND m.platform='internal' AND m.deleted_at IS NULL
         AND m.status IN ('received','failed') FOR NO KEY UPDATE OF r")
        .bind(id).fetch_optional(&mut **db).await?;
    let row = sqlx::query_as::<_, (Option<i32>, bool)>(
        "SELECT requester_user_id,created_at<clock_timestamp()-interval '1 hour'
         FROM public.messenger_messages WHERE id=$1 AND messenger_room_id IS NOT DISTINCT FROM $2
         AND platform='internal' AND direction='inbound' AND status IN ('received','failed')
         AND deleted_at IS NULL FOR NO KEY UPDATE",
    )
    .bind(id)
    .bind(room)
    .fetch_optional(&mut **db)
    .await?;
    let Some((requester, stale)) = row else {
        return Ok(false);
    };
    let linked:bool=sqlx::query_scalar(
        "SELECT EXISTS(SELECT FROM public.conversation_round_messages WHERE message_id=$1 AND role='input')
          OR EXISTS(SELECT FROM public.deep_submissions WHERE message_id=$1)
          OR EXISTS(SELECT FROM public.work WHERE messenger_message_id=$1)")
        .bind(id).fetch_one(&mut **db).await?;
    if linked || stale {
        // A lost receipt must never open another turn. Unprocessed historical
        // text remains available to Dream without creating business effects.
        sqlx::query("UPDATE public.messenger_messages SET status='admitted',last_error=NULL,
            metadata=CASE WHEN $2 THEN metadata ELSE metadata || jsonb_build_object('inbound_admission',
              jsonb_build_object('disposition','dream_only','reason','instant_message_older_than_one_hour',
                'decided_at',clock_timestamp(),'age_seconds',floor(extract(epoch FROM clock_timestamp()-created_at)))) END
            WHERE id=$1").bind(id).bind(linked).execute(&mut **db).await?;
        return Ok(true);
    }
    let (Some(room), Some(requester)) = (room, requester) else {
        return Err(TextRejection::Unsupported);
    };
    let denied = || TextRejection::Inference(InferenceError::Forbidden);
    let target = lock_target(db, room, requester)
        .await
        .map_err(TextRejection::Inference)?
        .ok_or_else(denied)?;
    if !channel_enabled(db).await? || !target_enabled(db, &target).await? {
        return Err(denied());
    }
    // Historical records have no session. Require one current role that
    // independently authorizes both sending and dialogue with this agent.
    let roles=sqlx::query_scalar::<_,i32>(
        "SELECT a.role_id FROM public.assignments a JOIN public.role_privileges rp ON rp.role_id=a.role_id
         JOIN public.privileges p ON p.id=rp.privilege_id AND p.code='CHAT_SEND'
         WHERE a.user_id=$1 AND a.deleted_at IS NULL ORDER BY a.id FOR SHARE OF a,rp,p")
        .bind(requester).fetch_all(&mut **db).await?;
    let mut granted = None;
    for role in roles {
        if lock_human_dialogue_for_role(db, target.agent_id, requester, Some(role)).await? {
            granted = Some(role);
            break;
        }
    }
    let role = granted.ok_or_else(denied)?;
    if pending_interaction(db, &target).await?.is_some() {
        return Err(TextRejection::Busy);
    }
    let (text,metadata,reply):(String,Value,Option<String>)=sqlx::query_as(
        "UPDATE public.messenger_messages m SET status='admitted', last_error=NULL
         WHERE m.id=$1 AND m.connection_id=$2 AND m.service_id=$3 AND m.room_id=$4
           AND m.sender_messenger_user_id=$5 AND m.messenger_user_id=$5 AND m.user_id=$6
           AND m.metadata->>'sender_id'=$6 AND m.metadata->'sender_is_ai'='false'::jsonb
           AND m.metadata->>'recipient_id'=$7 AND m.metadata->'recipient_agent_id'=to_jsonb($8::int)
           AND m.metadata->'recipient_is_ai'='true'::jsonb
           AND NOT m.topic_overridden AND char_length(m.text) BETWEEN 1 AND 100000
           AND coalesce(m.attachments,'[]'::jsonb)='[]'::jsonb
           AND NOT EXISTS(SELECT FROM public.messenger_message_files WHERE message_id=m.id)
           AND NOT EXISTS(SELECT FROM public.messenger_messages later WHERE later.messenger_room_id=m.messenger_room_id
             AND later.journal_position>m.journal_position AND later.deleted_at IS NULL
             AND later.status IN ('admitted','sent','accepted'))
         RETURNING m.text,m.metadata,m.reply_to")
        .bind(id).bind(target.connection_id).bind(target.service_id).bind(&target.locator)
        .bind(target.sender_id).bind(&target.sender_external).bind(&target.agent_external).bind(target.agent_id)
        .fetch_optional(&mut **db).await?.ok_or(TextRejection::Unsupported)?;
    let language = match metadata["language"].as_str() {
        Some("fr") => "fr",
        Some("zh") => "zh",
        _ => "en",
    };
    if text.trim().is_empty()
        || !WorkInput::default().matches(&metadata)
        || [
            "rust_chat_file",
            "rust_native_image",
            "displayed_document_uri",
            "document_focus",
            "chat_desktop_screen_source",
            "repository_context",
            "process_editor_context",
            "project_task_id",
            "chat_context_hash",
            "editor_tool_surface",
            "inbound_admission",
        ]
        .iter()
        .any(|key| metadata.get(*key).is_some())
        || !metadata["resource_uris"].is_null() && metadata["resource_uris"] != json!([])
    {
        return Err(TextRejection::Unsupported);
    }
    let expected = metadata["chat_expected_deep"].as_bool();
    let mode = deep::mode(db, room, &text, expected, false).await?;
    // Never reinterpret a previously normalized standard message, or move a
    // pending input to a different runtime after an operator changed drivers.
    // The internal assignment uses embedded Claude for Deep. A prior session
    // with a different driver must not be migrated by a startup retry.
    if !matches!(mode, deep::Mode::Standard) {
        let internal: bool = sqlx::query_scalar(
            "SELECT agent_driver='internal'
                AND NOT EXISTS (
                    SELECT FROM public.deep_sessions s WHERE s.room_id=$2 AND s.closed_at IS NULL
                      AND (s.driver_code<>'claude_embedded' OR s.agent_id<>$1 OR s.requester_user_id<>$3
                           OR s.workspace_bound OR s.workspace_id IS NOT NULL))
                AND NOT EXISTS (
                    SELECT FROM public.deep_submissions d
                    JOIN public.messenger_messages newer ON newer.id=d.message_id
                    JOIN public.messenger_messages source ON source.id=$4
                    WHERE newer.messenger_room_id=$2 AND newer.journal_position>source.journal_position)
             FROM public.agents WHERE id=$1 AND deleted_at IS NULL FOR SHARE",
        )
        .bind(target.agent_id)
        .bind(room)
        .bind(requester)
        .bind(id)
        .fetch_one(&mut **db)
        .await?;
        if !internal || metadata["chat_composer_text_format"] == "standard" {
            return Err(TextRejection::Unsupported);
        }
    }
    let prompt = match mode {
        deep::Mode::Standard => &text[..],
        // A bare toggle has no safe direction without the composer's
        // confirmed setting. mode() already checked it against the room.
        deep::Mode::Toggle { enabled } if expected.is_some() && reply.is_none() => {
            deep::toggle(db, &target, id, enabled, language, encryption).await?;
            return Ok(true);
        }
        // A leading @deep explicitly names the route. Otherwise require
        // the stored confirmation rather than relying on today's room mode.
        deep::Mode::Deep { prompt } if expected == Some(true) || prompt != text.as_str() => prompt,
        _ => return Err(TextRejection::Unsupported),
    };
    if crate::app::dispatch::directives(prompt).any(|(_, directive)| {
        matches!(
            directive.to_ascii_lowercase().as_str(),
            "deep" | "work" | "exec" | "plan" | "standard" | "high" | "eff"
                | "effort" | "approve" | "topic"
        )
    }) {
        return Err(TextRejection::Unsupported);
    }
    let reply = if let Some(remote) = reply {
        let anchor = sqlx::query_scalar::<_, Uuid>(
            "SELECT id FROM public.messenger_messages WHERE messenger_room_id=$1
             AND remote_message_id=$2 AND deleted_at IS NULL AND id<>$3 LIMIT 2",
        )
        .bind(room)
        .bind(remote)
        .bind(id)
        .fetch_all(&mut **db)
        .await?;
        let [anchor] = anchor.as_slice() else {
            return Err(TextRejection::Unsupported);
        };
        Some(
            resolve_reply(db, &target, *anchor)
                .await?
                .filter(|a| !a.clarification)
                .ok_or_else(denied)?,
        )
    } else {
        None
    };
    let turn = Turn {
        message_id: id,
        text: prompt,
        language,
        reply: reply.as_ref(),
        image_uri: None,
    };
    if matches!(mode, deep::Mode::Deep { .. }) {
        deep::admit_for_requester_role(db, store, &target, turn, encryption, None, Some(role))
            .await?;
    } else {
        let plan = text_admission::prepare(db, store, &target, language).await?;
        text_admission::admit(db, store, &target, plan, turn).await?;
    }
    Ok(true)
}

#[cfg(test)]
mod tests;
