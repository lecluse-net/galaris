//! Historical Chat rounds may have retained only their input messages.
use super::*;
use crate::app::{
    conversation::text_admission::{self, TextRejection, Turn},
    messenger::native_input,
};

pub(in crate::app::conversation) const HAS_INPUTS: &str = "r.voice_session_id IS NULL
    AND NOT r.contact_authorization_pending AND r.status<>'PAUSED'
    AND EXISTS (SELECT FROM public.conversation_round_messages l
        JOIN public.messenger_messages m ON m.id=l.message_id AND m.messenger_room_id=r.room_id
        WHERE l.round_id=r.id AND l.role='input' AND m.direction='inbound' AND m.platform='internal'
        AND m.status='admitted' AND m.deleted_at IS NULL AND m.requester_user_id=r.requester_user_id)";

/// A parked round has no live lease. Retire its authorizations in the
/// admission transaction so a late approval cannot wake both executions.
pub(super) async fn supersede_wait(
    db: &mut Tx<'_>, room: Uuid, source: Uuid,
) -> Result<(), InferenceError> {
    let agent = sqlx::query_scalar::<_, i32>(
        "UPDATE public.conversation_rounds r SET status='SUPERSEDED',
                delivery_state='SKIPPED',finished_at=clock_timestamp(),encrypted_checkpoint=NULL
         FROM public.messenger_rooms m JOIN public.connections c ON c.id=m.connection_id
         WHERE r.id=$1 AND r.room_id=$2 AND m.id=r.room_id AND r.lease_token IS NULL
           AND r.status IN ('WAITING_APPROVAL','FROZEN') AND NOT r.contact_authorization_pending
         RETURNING c.agent_id",
    ).bind(source).bind(room).fetch_optional(&mut **db).await.map_err(storage)?
        .ok_or(InferenceError::Forbidden)?;
    crate::app::services::revoke_contexts_in(db, agent, &[format!("round:{source}")])
        .await.map_err(storage)?;
    sqlx::query("UPDATE public.conversation_round_messages SET consumed_at=clock_timestamp()
                 WHERE round_id=$1 AND role='input' AND consumed_at IS NULL")
        .bind(source).execute(&mut **db).await.map_err(storage)?;
    Ok(())
}

pub(super) async fn from_inputs(
    db: &mut Tx<'_>, store: &InferenceStore, room: Uuid, source: Uuid,
    requester: i32, role: Option<i32>,
) -> Result<Control, InferenceError> {
    let Some(target) = native_input::text_target(db, room, requester).await? else {
        return Ok(Control::Unavailable);
    };
    let inputs = sqlx::query_as::<_, (Uuid, Option<String>, String)>(sqlx::AssertSqlSafe(format!(
        "SELECT l.message_id,m.text,r.language FROM public.conversation_rounds r
         JOIN public.conversation_round_messages l ON l.round_id=r.id AND l.role='input'
         LEFT JOIN public.messenger_messages m ON m.id=l.message_id AND m.messenger_room_id=r.room_id
              AND m.requester_user_id=$3 AND m.created_by=$3 AND m.connection_id=$4
              AND m.direction='inbound' AND m.platform='internal' AND m.status='admitted' AND m.deleted_at IS NULL
         WHERE r.id=$1 AND r.room_id=$2 AND {HAS_INPUTS}
           AND NOT EXISTS (SELECT FROM public.conversation_rounds other WHERE other.room_id=r.room_id
               AND other.status IN ('CLAIMED','RUNNING','FROZEN','WAITING_APPROVAL','PAUSED'))
         ORDER BY l.sequence,l.message_id FOR SHARE OF l"
    ))).bind(source).bind(room).bind(requester).bind(target.connection_id)
        .fetch_all(&mut **db).await.map_err(storage)?;
    let Some((message_id, _, language)) = inputs.last() else {
        return Ok(Control::Unavailable);
    };
    let ids: Vec<_> = inputs.iter().map(|row| row.0).collect();
    let image = super::super::image_input::bound_image(db, &ids).await?;
    if image.as_ref().is_some_and(|image| Some(image.binding.role_id) != role) {
        return Err(InferenceError::Forbidden);
    }
    let text = inputs.iter().map(|row| row.1.clone().ok_or(InferenceError::Forbidden))
        .collect::<Result<Vec<_>, _>>()?;
    let prompt = text_admission::continuation_prompt(None, &text);
    let admitted = async {
        let plan = text_admission::prepare(db, store, &target, language).await?;
        text_admission::admit(db, store, &target, plan, Turn {
            message_id: *message_id, text: &prompt, language, reply: None,
            image_uri: image.as_ref().map(|image| image.uri.as_str()),
        }).await
    }.await;
    let attempt = match admitted {
        Ok(id) => id,
        Err(TextRejection::Inference(error)) => return Err(error),
        Err(TextRejection::Storage(error)) => return Err(storage(error)),
        Err(_) => return Ok(Control::Unavailable),
    };
    let next = sqlx::query_scalar::<_, Uuid>(
        "UPDATE public.conversation_rounds r SET source_round_id=$1
         FROM public.conversation_round_attempts a WHERE a.id=$2 AND a.round_id=r.id
         AND r.room_id=$3 AND r.requester_user_id=$4 RETURNING r.id",
    ).bind(source).bind(attempt).bind(room).bind(requester)
        .fetch_one(&mut **db).await.map_err(storage)?;
    sqlx::query("UPDATE public.conversation_rounds SET resolved_by_round_id=$2 WHERE id=$1")
        .bind(source).bind(next).execute(&mut **db).await.map_err(storage)?;
    Ok(Control::Accepted(receipt(next, "CLAIMED", None)))
}
