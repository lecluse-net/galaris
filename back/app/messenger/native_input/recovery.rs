//! One startup pass over native journal entries left by the former two-commit writer.
//! Modern Chat creates the input and the conversation in one transaction.
use super::*;
use crate::app::{
    agent::dialogue::lock_contact_role,
    messenger::response::{self, ModelIssue, TextRejection},
};
use crate::core::crypto::Encryption;
use sqlx::{Acquire, PgPool};

pub(crate) async fn reconcile_internal_admissions(
    pool: &PgPool,
    encryption: Option<&Encryption>,
) -> Result<usize, sqlx::Error> {
    let pending = sqlx::query_scalar::<_, Uuid>(
        "SELECT id FROM public.messenger_messages WHERE platform='internal' AND direction='inbound'
         AND status IN ('received','failed') AND deleted_at IS NULL
         ORDER BY created_at,id",
    )
    .fetch_all(pool)
    .await?;
    let mut count = 0;
    for id in pending {
        let mut db = pool.begin().await?;
        let recovered = recover(&mut db, pool, id, encryption).await?;
        db.commit().await?;
        count += usize::from(recovered);
    }
    Ok(count)
}

async fn recover(
    db: &mut Tx<'_>,
    pool: &PgPool,
    id: Uuid,
    encryption: Option<&Encryption>,
) -> Result<bool, sqlx::Error> {
    let mut attempt = db.begin().await?;
    match retry(&mut attempt, pool, id, encryption).await {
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
                TextRejection::ModelUnavailable(ModelIssue::Setting(setting)) => {
                    setting.message("en")
                }
                TextRejection::ModelUnavailable(_) => "ModelUnavailable",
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
    pool: &PgPool,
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
        "SELECT requester_user_id,
                metadata#>>'{inbound_admission,disposition}' IS NOT DISTINCT FROM 'dream_only'
         FROM public.messenger_messages WHERE id=$1 AND messenger_room_id IS NOT DISTINCT FROM $2
         AND platform='internal' AND direction='inbound' AND status IN ('received','failed')
         AND deleted_at IS NULL FOR NO KEY UPDATE",
    )
    .bind(id)
    .bind(room)
    .fetch_optional(&mut **db)
    .await?;
    let Some((requester, archived)) = row else {
        return Ok(false);
    };
    let linked:bool=sqlx::query_scalar(
        "SELECT EXISTS(SELECT FROM public.conversation_round_messages WHERE message_id=$1 AND role='input')
          OR EXISTS(SELECT FROM public.deep_submissions WHERE message_id=$1)
          OR EXISTS(SELECT FROM public.work WHERE messenger_message_id=$1)")
        .bind(id).fetch_one(&mut **db).await?;
    if linked || archived {
        // A lost receipt must never open another turn. Unprocessed historical
        // text remains available to Dream without creating business effects.
        sqlx::query(
            "UPDATE public.messenger_messages SET status='admitted',last_error=NULL WHERE id=$1",
        )
        .bind(id)
        .execute(&mut **db)
        .await?;
        return Ok(true);
    }
    let (Some(room), Some(requester)) = (room, requester) else {
        return Err(TextRejection::Unsupported);
    };
    let denied = || TextRejection::Inference(InferenceError::Forbidden);
    let target = text_target(db, room, requester)
        .await
        .map_err(TextRejection::Inference)?
        .ok_or_else(denied)?;
    if !channel_enabled(db).await? || !target_enabled(db, &target).await? {
        return Err(denied());
    }
    // Historical records have no session. Require one current role that
    // independently authorizes both sending and dialogue with this agent.
    let roles = crate::core::authorize::lock_roles_for(db, requester, "CHAT_SEND").await?;
    let role = lock_contact_role(db, target.agent_id, requester, &roles)
        .await?
        .ok_or_else(denied)?;
    if waiting_interactions(db, &target).await?.is_some() {
        return Err(TextRejection::Busy);
    }
    let (text,metadata,reply):(String,Value,Option<String>)=sqlx::query_as(
        "UPDATE public.messenger_messages m SET status='admitted', last_error=NULL
         WHERE m.id=$1 AND m.connection_id=$2 AND m.service_id=$3 AND m.room_id=$4
           AND m.sender_messenger_user_id=$5 AND m.messenger_user_id=$5 AND m.user_id=$6
           AND m.metadata->>'sender_id'=$6 AND m.metadata->'sender_is_ai'='false'::jsonb
           AND m.metadata->>'recipient_id'=$7 AND m.metadata->'recipient_agent_id'=to_jsonb($8::int)
           AND m.metadata->'recipient_is_ai'='true'::jsonb
           AND NOT m.topic_overridden AND char_length(m.text) >= 1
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
    response::request_native(db, pool, encryption, response::Native {
        target: &target,
        message_id: id,
        text: &text,
        language,
        reply: None,
        image_uri: None,
        role: Some(role),
        mode: response::Mode::Recovery { metadata: &metadata, reply },
    }).await?;
    Ok(true)
}

#[cfg(test)]
#[path = "../tests/native_input/recovery/mod.rs"]
mod tests;
