//! Handle requests emitted by the Messenger journal.
use super::{deep_text_admission as deep, text_admission::{self, TextRejection, Turn}};
use crate::app::{
    inference::{contracts::InferenceError, store::InferenceStore},
    messenger::{native_input, response::{Mode, Native}},
};
use crate::core::crypto::Encryption;
use sqlx::{PgPool, Postgres, Transaction};
use uuid::Uuid;

pub(crate) async fn respond(
    db: &mut Transaction<'_, Postgres>,
    pool: &PgPool,
    encryption: Option<&Encryption>,
    input: Native<'_>,
) -> Result<(), TextRejection> {
    let store = InferenceStore::new(pool.clone());
    let Native { target, message_id, text, language, reply, image_uri, role, mode } = input;
    let turn = Turn { message_id, text, language, reply, image_uri };
    match mode {
        Mode::Standard { voice_session } => {
            text_admission::pause_for_input(db, &store, target, voice_session).await?;
            let plan = text_admission::prepare(db, &store, target, language).await?;
            text_admission::admit(db, &store, target, plan, turn).await?;
        }
        Mode::Deep { repository } => {
            deep::admit_for_requester_role(db, &store, target, turn, encryption, repository, role).await?;
        }
        Mode::Redirect => {
            deep::admit_redirect(db, &store, target, message_id, text, reply, language, encryption, role).await?;
        }
        Mode::Recovery { metadata, reply } => {
            return recover(db, &store, target, message_id, text, language, role, metadata, reply, encryption).await;
        }
    }
    Ok(())
}

async fn recover(
    db: &mut Transaction<'_, Postgres>,
    store: &InferenceStore,
    target: &native_input::Target,
    id: Uuid,
    text: &str,
    language: &str,
    role: Option<i32>,
    metadata: &serde_json::Value,
    reply: Option<String>,
    encryption: Option<&Encryption>,
) -> Result<(), TextRejection> {
    let denied = || TextRejection::Inference(InferenceError::Forbidden);
    let room = target.room_id;
    let requester = target.requester;
    let expected = metadata["chat_expected_deep"].as_bool();
    let mode = deep::mode(db, room, text, expected, false).await?;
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
        deep::Mode::Standard => text,
        // A bare toggle has no safe direction without the composer's
        // confirmed setting. mode() already checked it against the room.
        deep::Mode::Toggle { enabled } if expected.is_some() && reply.is_none() => {
            deep::toggle(db, target, id, enabled, language, encryption).await?;
            return Ok(());
        }
        // A leading @deep explicitly names the route. Otherwise require
        // the stored confirmation rather than relying on today's room mode.
        deep::Mode::Deep { prompt } if expected == Some(true) || prompt != text => prompt,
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
            native_input::resolve_reply(db, target, *anchor)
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
        deep::admit_for_requester_role(db, store, target, turn, encryption, None, role)
            .await?;
    } else {
        let plan = text_admission::prepare(db, store, target, language).await?;
        text_admission::admit(db, store, target, plan, turn).await?;
    }
    Ok(())
}
