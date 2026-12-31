//! Resume a paused response or start a separate round from the original inputs.

use serde::Serialize;
use serde_json::{Value, json};
use sqlx::{Acquire, FromRow, Postgres, Transaction};
use uuid::Uuid;

use super::{
    execution::{self, NATIVE_TEXT_WORKER, OriginClaim},
    inference::RoundClaim,
    work_command::{PREPARATION_PURPOSE, PREPARATION_WORKER, worker as work_preparation},
};
use crate::app::{
    inference::contracts::{AIResult, InferenceError, InferenceRequest},
    inference::{
        embedded_limit::{self, LimitError},
        store::{InferenceAuthority, InferenceStore},
    },
};

pub(super) mod deferred;
mod reissue;
pub(super) use reissue::HAS_INPUTS;

type Tx<'a> = Transaction<'a, Postgres>;

#[derive(Serialize)]
pub(crate) struct Receipt {
    round_id: Uuid,
    status: String,
    control_action: Option<String>,
}

pub(crate) enum Control {
    Accepted(Receipt),
    NotFound,
    AttemptChanged,
    Unavailable,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Action {
    /// Internal only. A new message starts a fresh inference, never a manual resume.
    FollowUp,
    Pause,
    Stop,
    Resume,
    Restart,
    Respond,
}

impl Action {
    const fn code(self) -> &'static str {
        match self {
            Self::Pause => "pause",
            Self::FollowUp | Self::Stop => "stop",
            Self::Resume => "resume",
            Self::Restart => "restart",
            Self::Respond => "respond",
        }
    }

    const fn acknowledged_status(self) -> &'static str {
        match self {
            Self::FollowUp => "SUCCEEDED",
            Self::Pause | Self::Respond => "PAUSED",
            Self::Stop => "CANCELLED",
            Self::Resume | Self::Restart => "CLAIMED",
        }
    }
}

#[derive(FromRow)]
struct Round {
    status: String,
    control_action: Option<String>,
    attempt_count: i32,
    lease_token: Option<Uuid>,
    requester_user_id: Option<i32>,
    stoppable: bool,
}

#[derive(FromRow)]
struct NativeAttempt {
    id: Uuid,
    lease_token: Uuid,
    origin_claim: Value,
    input_ids: Vec<Uuid>,
    image_input: bool,
    work_preparation: bool,
    committed_effect: bool,
}

// The activity view can advertise this control only for the same kind of
// source we can stop, and leaves pending/terminal operations to their owners.
pub(super) const STOPPABLE: &str = "r.driver_code='internal' AND r.voice_session_id IS NULL
    AND (r.delivery_state='PENDING' OR (r.status='CANCELLED' AND r.delivery_state='SKIPPED')) AND NOT r.effect_started AND NOT r.contact_authorization_pending
    AND r.encrypted_checkpoint IS NULL AND r.process_launch_admission IS NULL AND r.process_preparations IS NULL
    AND NOT EXISTS (SELECT FROM public.conversation_round_messages l WHERE l.round_id=r.id AND l.role='output')";

pub(super) const NATIVE_ATTEMPT_FROM: &str = "FROM public.conversation_round_attempts a
        JOIN public.llm_inferences i ON i.id=a.id AND i.requester_user_id=r.requester_user_id
             AND i.authority->>'source_kind'='conversation' AND i.authority->>'source_id'=concat('round:',r.id,':attempt:',a.id)
             AND i.request#>>'{origin,kind}'='conversation' AND i.request#>>'{origin,round_id}'=r.id::text
             AND i.authority->'manual_driver' IS DISTINCT FROM 'true'::jsonb";

pub(super) const NATIVE_ATTEMPT_WHERE: &str = "a.round_id=r.id AND a.attempt_number=r.attempt_count
          AND (r.lease_token IS NULL OR (a.lease_token=r.lease_token AND a.status='CLAIMED'))
          AND ((a.worker_id=$3 AND i.request->>'purpose'='conversation.text' AND i.request#>>'{output,kind}'='text'
                AND i.authority#>>'{origin_claim,kind}'='round' AND i.authority#>>'{origin_claim,round_id}'=r.id::text
                AND i.authority#>>'{origin_claim,attempt_id}'=a.id::text
                AND i.authority#>>'{origin_claim,lease_token}'=a.lease_token::text)
            OR (a.worker_id=$4 AND i.request->>'purpose'='conversation.work_objective'
                AND i.request#>>'{output,kind}'='tool_json' AND i.request#>>'{output,name}'='final_result'
                AND i.authority#>>'{origin_claim,kind}'='work_objective'
                AND i.authority#>>'{origin_claim,round,round_id}'=r.id::text
                AND i.authority#>>'{origin_claim,round,attempt_id}'=a.id::text
                AND i.authority#>>'{origin_claim,round,lease_token}'=a.lease_token::text
                AND i.authority#>>'{origin_claim,input_id}'=i.authority->>'conversation_input_id'))";

pub(super) const NATIVE_INPUT_LINKS: &str = "JOIN LATERAL (
         SELECT array_agg(l.message_id ORDER BY l.sequence,l.message_id) AS ids
         FROM public.conversation_round_messages l
         LEFT JOIN public.messenger_messages m ON m.id=l.message_id AND m.messenger_room_id=r.room_id
              AND m.requester_user_id=r.requester_user_id AND m.platform='internal' AND m.direction='inbound'
              AND m.status='admitted' AND m.deleted_at IS NULL
         WHERE l.round_id=r.id AND l.role='input'
         HAVING count(*)>0 AND count(m.id)=count(*)
    ) inputs ON to_jsonb(inputs.ids)=coalesce(i.authority->'conversation_input_ids',jsonb_build_array(i.authority->'conversation_input_id'))";

/// The caller has locked the room and authenticated the sender. A deferred
/// approval can be held in place even when a regular pause is unavailable.
#[cfg(test)]
pub(crate) async fn execution_controls(
    db: &mut Tx<'_>,
    inference: Uuid,
) -> Result<(bool, bool), sqlx::Error> {
    let controls = sqlx::query_as::<_, (bool, bool)>(sqlx::AssertSqlSafe(format!(
        "SELECT coalesce(i.authority#>'{{approval_batch,settled}}'='false'::jsonb
                    AND r.control_action IS NULL AND r.status IN ('CLAIMED','RUNNING'),false)
                  OR coalesce(({STOPPABLE}) AND NOT (a.inference_admission ? 'native_effect')
                    AND r.control_action IS NULL,false),
                coalesce(({STOPPABLE}) AND NOT (a.inference_admission ? 'native_effect'),false)
         FROM public.llm_inferences i
         JOIN public.conversation_round_attempts a ON a.id=i.id
         JOIN public.conversation_rounds r ON r.id=a.round_id AND a.attempt_number=r.attempt_count
         WHERE i.id=$1 AND i.request->>'purpose'='conversation.text'
           AND ((r.status IN ('CLAIMED','RUNNING') AND a.status='CLAIMED' AND a.lease_token=r.lease_token)
                OR (r.status IN ('FROZEN','PAUSED') AND r.lease_token IS NULL))"
    ))).bind(inference).fetch_optional(&mut **db).await?;
    Ok(controls.unwrap_or_default())
}

async fn lock_round(
    db: &mut Tx<'_>,
    room: Uuid,
    round: Uuid,
    pending_only: bool,
) -> Result<Option<Round>, InferenceError> {
    sqlx::query_as::<_, Round>(sqlx::AssertSqlSafe(format!(
        "SELECT CASE WHEN r.status='PREPARING' THEN 'RUNNING' ELSE r.status END AS status,
                r.control_action,r.attempt_count,r.lease_token,r.requester_user_id,({STOPPABLE}) AS stoppable
         FROM public.conversation_rounds r WHERE r.id=$1 AND r.room_id=$2 AND r.voice_session_id IS NULL
           AND (NOT $3 OR r.control_action IN ('stop','pause','respond'))
         FOR UPDATE OF r",
    ))).bind(round).bind(room).bind(pending_only).fetch_optional(&mut **db).await.map_err(storage)
}

async fn attempt(
    db: &mut Tx<'_>,
    room: Uuid,
    round: Uuid,
    include_effects: bool,
) -> Result<Option<NativeAttempt>, InferenceError> {
    sqlx::query_as::<_, NativeAttempt>(sqlx::AssertSqlSafe(format!(
        "SELECT attempt.id,attempt.lease_token,attempt.origin_claim,attempt.input_ids,attempt.image_input,
                attempt.work_preparation,attempt.committed_effect
         FROM public.conversation_rounds r JOIN LATERAL (
             SELECT a.id,a.lease_token,i.authority->'origin_claim' AS origin_claim,inputs.ids AS input_ids,
                    i.authority ? 'conversation_image' AS image_input,
                    (i.request->>'purpose'='conversation.work_objective') AS work_preparation,
                    a.inference_admission ? 'native_effect' AS committed_effect
             {NATIVE_ATTEMPT_FROM} {NATIVE_INPUT_LINKS} WHERE {NATIVE_ATTEMPT_WHERE} AND ($5 OR NOT (a.inference_admission ? 'native_effect'))
         ) attempt ON true WHERE r.id=$1 AND r.room_id=$2",
    )))
    .bind(round)
    .bind(room)
    .bind(NATIVE_TEXT_WORKER)
    .bind(PREPARATION_WORKER)
    .bind(include_effects)
    .fetch_optional(&mut **db)
    .await
    .map_err(storage)
}

pub(crate) async fn request(
    db: &mut Tx<'_>,
    store: &InferenceStore,
    room_id: Uuid,
    round_id: Uuid,
    requester: i32,
    role_id: Option<i32>,
    expected_attempt: i32,
    action: Action,
) -> Result<Control, InferenceError> {
    let Some(round) = lock_round(db, room_id, round_id, false).await? else {
        return Ok(Control::NotFound);
    };
    if round.requester_user_id != Some(requester) {
        return Ok(Control::Unavailable);
    }
    if round.attempt_count != expected_attempt {
        return Ok(Control::AttemptChanged);
    }
    let action = if action == Action::Restart && round.status == "PAUSED" {
        Action::Resume
    } else {
        action
    };
    let follow_up = action == Action::FollowUp;
    let previous = attempt(db, room_id, round_id, follow_up || action == Action::Restart).await?;
    if action == Action::Restart && round.lease_token.is_none()
        && (round.status == "WAITING_APPROVAL" || (round.status == "FROZEN" && previous.is_none()))
    {
        reissue::supersede_wait(db, room_id, round_id).await?;
    }
    let Some(attempt) = previous else {
        if action == Action::Restart && round.lease_token.is_none() {
            return reissue::from_inputs(db, store, room_id, round_id, requester, role_id).await;
        }
        return Ok(Control::Unavailable);
    };
    // Unanswered inputs can be merged. After a committed action they belong
    // in history only: resubmitting them as instructions could repeat the action.
    let action = if follow_up {
        if attempt.work_preparation || round.control_action.is_some()
            || !matches!(round.status.as_str(), "CLAIMED" | "RUNNING")
        {
            return Ok(Control::Unavailable);
        }
        if attempt.committed_effect { Action::FollowUp } else { Action::Pause }
    } else {
        action
    };
    if action == Action::Restart && attempt.work_preparation {
        let pending = sqlx::query_scalar::<_, Uuid>(
            "SELECT id FROM conversation_rounds WHERE source_round_id=$1
             AND room_id=$2 AND requester_user_id=$3 AND status='PREPARING'",
        ).bind(round_id).bind(room_id).bind(requester)
            .fetch_optional(&mut **db).await.map_err(storage)?;
        if let Some(id) = pending {
            return Ok(Control::Accepted(receipt(id, "RUNNING", None)));
        }
        if round.lease_token.is_some() {
            let stop = Box::pin(request(db, store, room_id, round_id, requester,
                role_id, expected_attempt, Action::Stop)).await?;
            if !matches!(stop, Control::Accepted(_)) {
                return Ok(stop);
            }
        }
        let next = work_preparation::restart_in(db, store, attempt.id, role_id).await?;
        return Ok(Control::Accepted(receipt(next, "RUNNING", None)));
    }
    if action == Action::Respond && attempt.work_preparation {
        return Ok(Control::Unavailable);
    }
    if matches!(action, Action::Resume | Action::Respond | Action::Restart) && attempt.image_input {
        let Some(image) = super::image_input::bound_image(db, &attempt.input_ids).await? else {
            return Ok(Control::Unavailable);
        };
        if Some(image.binding.role_id) != role_id {
            return Ok(Control::Unavailable);
        }
    }
    if action == Action::Restart {
        return restart(db, store, room_id, round_id, round, attempt).await;
    }
    if action == Action::Respond && round.status == "PAUSED" {
        return start_response(db, store, room_id, round_id).await;
    }
    if action == Action::Resume {
        if attempt.work_preparation {
            return if round.status == "PAUSED"
                && round.stoppable
                && round.control_action.is_none()
                && work_preparation::resume_in(db, store, attempt.id, role_id).await?
            {
                Ok(Control::Accepted(receipt(round_id, "RUNNING", None)))
            } else {
                Ok(Control::Unavailable)
            };
        }
        return resume(db, store, room_id, round_id, round, attempt).await;
    }
    if round.status == action.acknowledged_status() {
        return Ok(Control::Accepted(receipt(round_id, &round.status, None)));
    }
    let can_control = match round.status.as_str() {
        "FROZEN" => round.lease_token.is_none(),
        "CLAIMED" | "RUNNING" => round.lease_token == Some(attempt.lease_token),
        "PAUSED" if action == Action::Stop => round.lease_token.is_none(),
        _ => false,
    };
    if !round.stoppable
        || !can_control
        || round
            .control_action
            .as_deref()
            .is_some_and(|requested| requested != action.code() && action != Action::Stop)
    {
        return Ok(Control::Unavailable);
    }
    if !follow_up && matches!(action, Action::Pause | Action::Respond) && round.control_action.is_none() {
        let claim = if attempt.work_preparation {
            serde_json::from_value(attempt.origin_claim["round"].clone())
                .map_err(|_| InferenceError::Storage)?
        } else {
            let OriginClaim::Round(claim) = serde_json::from_value(attempt.origin_claim.clone())
                .map_err(|_| InferenceError::Storage)?
            else {
                return Ok(Control::Unavailable);
            };
            claim
        };
        if !has_resume_budget(db, &claim, attempt.work_preparation).await? {
            return Ok(Control::Unavailable);
        }
    }
    // The operation lock serializes with a worker claim. A pending control
    // blocks both lease renewal and publication while the stream drains.
    let source = format!("round:{round_id}:attempt:{}", attempt.id);
    let purpose = if attempt.work_preparation {
        PREPARATION_PURPOSE
    } else {
        "conversation.text"
    };
    // A queued inference can settle synchronously below. Its execution
    // projection must see whether this transaction requested Pause or Stop.
    set_control(db, round_id, action).await?;
    let settled = store
        .stop_queued_round_in(db, attempt.id, &source, &attempt.origin_claim, purpose)
        .await
        .map_err(|_| InferenceError::Storage)?;
    if !settled && round.control_action.as_deref() != Some(action.code()) {
        crate::app::inference::store::profile_controls::round_changed(db, attempt.id).await?;
    }
    if let Some((_, authority, _, result)) = store
        .terminal_in(db, attempt.id)
        .await
        .map_err(|_| InferenceError::Storage)?
    {
        if !matches_authority(&attempt, &authority) {
            return Ok(Control::Unavailable);
        }
        finish(
            db,
            store,
            round_id,
            round.lease_token,
            &attempt,
            result,
            action,
        )
        .await?;
        if action == Action::Respond {
            return start_response(db, store, room_id, round_id).await;
        }
        return Ok(Control::Accepted(receipt(
            round_id,
            action.acknowledged_status(),
            None,
        )));
    }
    if round.lease_token.is_none() {
        return Ok(Control::Unavailable);
    }
    Ok(Control::Accepted(receipt(
        round_id,
        &round.status,
        Some(action.code()),
    )))
}

async fn set_control(db: &mut Tx<'_>, round: Uuid, action: Action) -> Result<(), InferenceError> {
    sqlx::query("UPDATE public.conversation_rounds SET control_action=$2 WHERE id=$1")
        .bind(round)
        .bind(action.code())
        .execute(&mut **db)
        .await
        .map_err(storage)?;
    Ok(())
}

/// A control accepted before disconnection still releases its exact native lease.
pub(super) async fn lock_control_room(
    db: &mut Tx<'_>,
    room: Uuid,
    round: Uuid,
) -> Result<bool, InferenceError> {
    Ok(sqlx::query_scalar::<_, bool>(
        "SELECT true FROM public.messenger_rooms r
         JOIN public.connections c ON c.id=r.connection_id
         JOIN public.services s ON s.id=c.service_id AND s.code='chat'
         JOIN public.conversation_rounds t ON t.id=$2 AND t.room_id=r.id AND t.control_action IN ('stop','pause','respond')
         WHERE r.id=$1 AND r.kind='direct' AND r.conversation_type='text' AND r.deleted_at IS NULL
         FOR NO KEY UPDATE OF r",
    )
    .bind(room)
    .bind(round)
    .fetch_optional(&mut **db)
    .await
    .map_err(storage)?
    .unwrap_or(false))
}

/// The caller already proved the exact durable inference result and holds the
/// room lock. This path acknowledges the control even after its lease expires.
pub(super) async fn finish_requested_control(
    db: &mut Tx<'_>,
    store: &InferenceStore,
    room: Uuid,
    claim: &RoundClaim,
    authority: &InferenceAuthority,
    result: &AIResult,
) -> Result<bool, InferenceError> {
    let Some(round) = lock_round(db, room, claim.round_id, true).await? else {
        return Ok(false);
    };
    if !round.stoppable
        || !matches!(round.status.as_str(), "CLAIMED" | "RUNNING")
        || round.lease_token != Some(claim.lease_token)
    {
        return Ok(false);
    }
    let stopping = round.control_action.as_deref() == Some("stop");
    let Some(attempt) = attempt(db, room, claim.round_id, stopping).await? else {
        return Ok(false);
    };
    if attempt.id != claim.attempt_id || !matches_authority(&attempt, authority) {
        return Ok(false);
    }
    let action = match round.control_action.as_deref() {
        Some("pause") => Action::Pause,
        Some("respond") if !attempt.work_preparation => Action::Respond,
        Some("stop") if attempt.committed_effect && !attempt.work_preparation => Action::FollowUp,
        _ => Action::Stop,
    };
    finish(
        db,
        store,
        claim.round_id,
        round.lease_token,
        &attempt,
        result.clone(),
        action,
    )
    .await?;
    if action == Action::Respond {
        start_response(db, store, room, claim.round_id).await?;
    }
    Ok(true)
}

fn matches_authority(attempt: &NativeAttempt, authority: &InferenceAuthority) -> bool {
    authority.origin_claim.as_ref() == Some(&attempt.origin_claim)
        && authority.matches_conversation_inputs(&attempt.input_ids)
        && !authority.manual_driver
}

pub(super) struct PausedSource {
    pub id: Uuid,
    pub draining_attempt: Option<Uuid>,
    pub inputs: Vec<Uuid>,
    pub request: InferenceRequest,
}

/// An existing deferred successor retains its inputs if Stop supersedes Pause.
pub(super) async fn draining_source_attempt(
    db: &mut Tx<'_>,
    room: Uuid,
    id: Uuid,
    requester: i32,
) -> Result<Option<Uuid>, InferenceError> {
    let Some(round) = lock_round(db, room, id, true).await? else {
        return Ok(None);
    };
    if round.requester_user_id != Some(requester)
        || !round.stoppable
        || !matches!(round.status.as_str(), "CLAIMED" | "RUNNING")
    {
        return Ok(None);
    }
    let native = attempt(db, room, id, round.control_action.as_deref() == Some("stop")).await?;
    Ok(native
        .filter(|attempt| {
            !attempt.work_preparation
                && round.lease_token == Some(attempt.lease_token)
        })
        .map(|attempt| attempt.id))
}

pub(super) async fn paused_source(
    db: &mut Tx<'_>,
    store: &InferenceStore,
    room: Uuid,
    id: Uuid,
    requester: i32,
) -> Result<Option<PausedSource>, InferenceError> {
    let Some(round) = lock_round(db, room, id, false).await? else {
        return Ok(None);
    };
    if round.requester_user_id != Some(requester) || !round.stoppable {
        return Ok(None);
    }
    let stopping = round.control_action.as_deref() == Some("stop");
    let Some(attempt) = attempt(db, room, id, stopping).await? else {
        return Ok(None);
    };
    if attempt.work_preparation {
        return Ok(None);
    }
    let (request, draining_attempt) = match (
        round.status.as_str(),
        round.control_action.as_deref(),
        round.lease_token,
    ) {
        ("PAUSED", None, None) => {
            let Some((request, _, _)) = frozen_pause(db, store, id, &attempt).await? else {
                return Ok(None);
            };
            (request, None)
        }
        ("CLAIMED" | "RUNNING", Some("pause" | "stop"), Some(lease))
            if lease == attempt.lease_token && (!stopping || attempt.committed_effect) => {
            let stored = store
                .read_in(db, attempt.id)
                .await
                .map_err(execution::store_error)?;
            let request =
                serde_json::from_value(stored.request).map_err(|_| InferenceError::Storage)?;
            let OriginClaim::Round(claim) = serde_json::from_value(attempt.origin_claim)
                .map_err(|_| InferenceError::Storage)?
            else {
                return Ok(None);
            };
            if !claim.permits(&request)
                || execution::native_input_ids(db, &claim).await? != attempt.input_ids
            {
                return Ok(None);
            }
            (request, Some(attempt.id))
        }
        _ => return Ok(None),
    };
    Ok(Some(PausedSource {
        id,
        draining_attempt,
        inputs: attempt.input_ids,
        request,
    }))
}

async fn frozen_pause(
    db: &mut Tx<'_>,
    store: &InferenceStore,
    round_id: Uuid,
    attempt: &NativeAttempt,
) -> Result<Option<(InferenceRequest, RoundClaim, InferenceAuthority)>, InferenceError> {
    let Some((data, authority, _, _)) = store
        .terminal_in(db, attempt.id)
        .await
        .map_err(execution::store_error)?
    else {
        return Ok(None);
    };
    if !matches_authority(attempt, &authority)
        || super::image_input::bound_image(db, &attempt.input_ids).await?
            != authority.conversation_image
    {
        return Ok(None);
    }
    let request = serde_json::from_value(data).map_err(|_| InferenceError::Storage)?;
    let OriginClaim::Round(claim) = execution::decode_claim(attempt.id, &request, &authority)?
    else {
        return Ok(None);
    };
    if claim.round_id != round_id
        || claim.lease_token != attempt.lease_token
        || execution::native_input_ids(db, &claim).await? != attempt.input_ids
    {
        return Ok(None);
    }
    Ok(Some((request, claim, authority)))
}

/// Keep the original result and grant the successor a fresh lease and journal.
async fn restart(
    db: &mut Tx<'_>,
    store: &InferenceStore,
    room_id: Uuid,
    round_id: Uuid,
    round: Round,
    attempt: NativeAttempt,
) -> Result<Control, InferenceError> {
    if let Some((id, status, action)) = sqlx::query_as::<_, (Uuid, String, Option<String>)>(
        "SELECT successor.id,successor.status,successor.control_action
         FROM conversation_rounds source JOIN conversation_rounds successor
           ON successor.id=source.resolved_by_round_id AND successor.source_round_id=source.id
           AND successor.room_id=source.room_id AND successor.requester_user_id=source.requester_user_id
         WHERE source.id=$1 AND successor.status IN ('FROZEN','CLAIMED','RUNNING','WAITING_APPROVAL','PAUSED')"
    ).bind(round_id).fetch_optional(&mut **db).await.map_err(storage)? {
        return Ok(Control::Accepted(receipt(id, &status, action.as_deref())));
    }
    let (data, authority) = store.restart_input_in(db, attempt.id)
        .await.map_err(execution::store_error)?;
    if !matches_authority(&attempt, &authority)
        || super::image_input::bound_image(db, &attempt.input_ids).await?
            != authority.conversation_image
    {
        return Ok(Control::Unavailable);
    }
    let mut request: InferenceRequest =
        serde_json::from_value(data).map_err(|_| InferenceError::Storage)?;
    let OriginClaim::Round(mut claim) = execution::decode_claim(attempt.id, &request, &authority)?
    else {
        return Ok(Control::Unavailable);
    };
    if claim.round_id != round_id || claim.lease_token != attempt.lease_token {
        return Ok(Control::Unavailable);
    }
    // The owner drains an active stream before its successor can claim the room.
    let draining = if round.lease_token.is_some() || round.status == "FROZEN" {
        match Box::pin(self::request(
            db, store, room_id, round_id,
            round.requester_user_id.ok_or(InferenceError::Forbidden)?,
            None, round.attempt_count, Action::Stop,
        )).await? {
            Control::Accepted(receipt) => receipt.control_action.is_some(),
            other => return Ok(other),
        }
    } else {
        false
    };
    claim.round_id = Uuid::new_v4();
    claim.attempt_id = Uuid::new_v4();
    claim.lease_token = Uuid::new_v4();
    request.run_id = claim.round_id;
    request.origin = claim.origin();
    let inserted = sqlx::query(
        "INSERT INTO public.conversation_rounds (id,room_id,requester_user_id,topic_id,language,driver_code,status,
                source_round_id,contact_memory_item_id,response_only,lease_owner,lease_token,lease_expires_at,attempt_count)
         SELECT $3,r.room_id,r.requester_user_id,r.topic_id,r.language,r.driver_code,CASE WHEN $7 THEN 'FROZEN' ELSE 'CLAIMED' END,
                r.id,r.contact_memory_item_id,r.response_only,$4,CASE WHEN NOT $7 THEN $5::uuid END,
                CASE WHEN NOT $7 THEN clock_timestamp()+make_interval(secs=>$6) END,1
         FROM public.conversation_rounds r WHERE r.id=$1 AND r.room_id=$2
           AND NOT EXISTS (SELECT FROM public.conversation_rounds other WHERE other.room_id=$2 AND other.id<>r.id
               AND other.status IN ('FROZEN','CLAIMED','RUNNING','WAITING_APPROVAL'))"
    ).bind(round_id).bind(room_id).bind(claim.round_id).bind(NATIVE_TEXT_WORKER).bind(claim.lease_token)
        .bind(execution::LEASE_SECONDS).bind(draining).execute(&mut **db).await.map_err(storage)?;
    if inserted.rows_affected() != 1 {
        return Ok(Control::Unavailable);
    }
    sqlx::query(
        "INSERT INTO public.conversation_round_messages(round_id,message_id,role,sequence)
         SELECT $2,message_id,role,sequence FROM public.conversation_round_messages
         WHERE round_id=$1 AND role='input'",
    )
    .bind(round_id)
    .bind(claim.round_id)
    .execute(&mut **db)
    .await
    .map_err(storage)?;
    let mut admission = json!({"tool_calls_used":0});
    if draining {
        admission["deferred_pause"] = json!(deferred::DeferredRequest {
            predecessor_attempt: attempt.id,
            input_id: attempt.input_ids[0],
            following_input_ids: attempt.input_ids[1..].to_vec(),
            recent_prompts: Vec::new(),
            claim: claim.clone(),
            request: request.clone(),
        });
    }
    sqlx::query(
        "INSERT INTO public.conversation_round_attempts
            (id,round_id,attempt_number,worker_id,lease_token,status,inference_admission)
         SELECT $2,$3,1,worker_id,$4,CASE WHEN $6 THEN 'AWAITING_PAUSE' ELSE 'CLAIMED' END,
                jsonb_build_object('model_id',inference_admission->'model_id',
                    'model_code',inference_admission->'model_code',
                    'reasoning_effort',inference_admission->'reasoning_effort',
                    'request_limit',inference_admission->'request_limit',
                    'tool_call_limit',inference_admission->'tool_call_limit') || $5::jsonb
         FROM public.conversation_round_attempts WHERE id=$1",
    )
    .bind(attempt.id)
    .bind(claim.attempt_id)
    .bind(claim.round_id)
    .bind(claim.lease_token)
    .bind(admission)
    .bind(draining)
    .execute(&mut **db)
    .await
    .map_err(storage)?;
    sqlx::query("UPDATE public.conversation_rounds SET resolved_by_round_id=$2 WHERE id=$1")
        .bind(round_id)
        .bind(claim.round_id)
        .execute(&mut **db)
        .await
        .map_err(storage)?;
    let next = claim.round_id;
    if !draining {
        execution::enqueue_resumed_round(db, store, claim, &request, authority.profile_fallback).await?;
    }
    super::activity::notify(db, room_id, next)
        .await
        .map_err(storage)?;
    Ok(Control::Accepted(receipt(next, if draining { "FROZEN" } else { "CLAIMED" }, None)))
}

async fn mark_response_only(db: &mut Tx<'_>, round: Uuid) -> Result<(), InferenceError> {
    sqlx::query("UPDATE public.conversation_rounds SET response_only=true WHERE id=$1")
        .bind(round)
        .execute(&mut **db)
        .await
        .map_err(storage)?;
    Ok(())
}

/// The prior worker has acknowledged the interruption. Do not start a
/// second provider call before that acknowledgement, or reinstate a
/// control which has been superseded by an explicit Stop.
async fn start_response(
    db: &mut Tx<'_>,
    store: &InferenceStore,
    room_id: Uuid,
    id: Uuid,
) -> Result<Control, InferenceError> {
    let Some(round) = lock_round(db, room_id, id, false).await? else {
        return Ok(Control::NotFound);
    };
    let Some(attempt) = attempt(db, room_id, id, false).await? else {
        return Ok(Control::Unavailable);
    };
    let mut launch = db.begin().await.map_err(storage)?;
    mark_response_only(&mut launch, id).await?;
    let result = resume(&mut launch, store, room_id, id, round, attempt).await;
    match result {
        Ok(Control::Accepted(status)) => {
            launch.commit().await.map_err(storage)?;
            Ok(Control::Accepted(status))
        }
        Err(InferenceError::Storage) => Err(InferenceError::Storage),
        _ => {
            // Permission loss or an exhausted configured allowance cannot
            // roll back a worker's acknowledgement of the previous pause.
            launch.rollback().await.map_err(storage)?;
            Ok(Control::Unavailable)
        }
    }
}

async fn resume(
    db: &mut Tx<'_>,
    store: &InferenceStore,
    room_id: Uuid,
    round_id: Uuid,
    round: Round,
    attempt: NativeAttempt,
) -> Result<Control, InferenceError> {
    if round.status != "PAUSED"
        || !round.stoppable
        || round.lease_token.is_some()
        || round.control_action.is_some()
    {
        return Ok(Control::Unavailable);
    }
    let newer = sqlx::query_scalar::<_, bool>(
        "SELECT EXISTS(SELECT FROM public.conversation_rounds WHERE room_id=$1 AND id<>$2
          AND status IN ('FROZEN','CLAIMED','RUNNING','PAUSED','WAITING_APPROVAL'))",
    )
    .bind(room_id)
    .bind(round_id)
    .fetch_one(&mut **db)
    .await
    .map_err(storage)?;
    if newer {
        return Ok(Control::Unavailable);
    }
    let Some((mut request, mut claim, authority)) =
        frozen_pause(db, store, round_id, &attempt).await?
    else {
        return Ok(Control::Unavailable);
    };
    if sqlx::query_scalar::<_, bool>("SELECT response_only FROM conversation_rounds WHERE id=$1")
        .bind(round_id)
        .fetch_one(&mut **db)
        .await
        .map_err(storage)?
    {
        const DIRECT: &str = "\nThe user requested a direct reply. Answer with the available information. No tools or actions are available.";
        if !request.system_prompt.ends_with(DIRECT) {
            request.system_prompt.push_str(DIRECT);
        }
    }
    if !has_resume_budget(db, &claim, false).await? {
        return Ok(Control::Unavailable);
    }
    claim.attempt_id = Uuid::new_v4();
    claim.lease_token = Uuid::new_v4();
    sqlx::query(
        "UPDATE public.conversation_rounds SET status='CLAIMED', attempt_count=attempt_count+1,
                lease_token=$2, lease_owner=$3, lease_expires_at=clock_timestamp()+make_interval(secs=>$4)
         WHERE id=$1",
    ).bind(round_id).bind(claim.lease_token).bind(NATIVE_TEXT_WORKER).bind(execution::LEASE_SECONDS)
     .execute(&mut **db).await.map_err(storage)?;
    sqlx::query(
        "INSERT INTO public.conversation_round_attempts
            (id,round_id,attempt_number,worker_id,lease_token,status,inference_admission)
         SELECT $2,round_id,attempt_number+1,worker_id,$3,'CLAIMED',inference_admission-'native_directory'
         FROM public.conversation_round_attempts WHERE id=$1",
    )
    .bind(attempt.id)
    .bind(claim.attempt_id)
    .bind(claim.lease_token)
    .execute(&mut **db)
    .await
    .map_err(storage)?;
    match execution::enqueue_resumed_round(db, store, claim, &request, authority.profile_fallback)
        .await
    {
        Ok(_) => Ok(Control::Accepted(receipt(
            round_id,
            Action::Resume.acknowledged_status(),
            None,
        ))),
        Err(InferenceError::Forbidden | InferenceError::ConnectionDenied) => {
            Ok(Control::Unavailable)
        }
        Err(error) => Err(error),
    }
}

async fn has_resume_budget(
    db: &mut Tx<'_>,
    claim: &RoundClaim,
    preparation: bool,
) -> Result<bool, InferenceError> {
    match embedded_limit::enforce(
        db,
        claim.round_id,
        claim.agent_id,
        claim.origin(),
        if preparation {
            PREPARATION_PURPOSE
        } else {
            "conversation.text"
        },
        claim.request_limit,
    )
    .await
    {
        Ok(()) => Ok(true),
        Err(LimitError::Exhausted | LimitError::InvalidClaim) => Ok(false),
        Err(LimitError::Storage) => Err(InferenceError::Storage),
    }
}

async fn finish(
    db: &mut Tx<'_>,
    store: &InferenceStore,
    round: Uuid,
    lease: Option<Uuid>,
    attempt: &NativeAttempt,
    mut result: AIResult,
    action: Action,
) -> Result<(), InferenceError> {
    // Keep the paid physical attempt intact. A stopped round never exposes a
    // candidate answer, even when the supplier result arrived before the stop.
    result.fail(InferenceError::Cancelled);
    result.prompt.clear();
    result.system_prompt.clear();
    result.messages.clear();
    result.metadata.clear();
    let mut outcome = serde_json::to_value(result).map_err(|_| InferenceError::Storage)?;
    outcome["schema_version"] = json!("galaris.execution-result/v1");
    if !attempt.work_preparation {
        execution::account_retry(db, round, attempt.id, &mut outcome).await?;
    }
    let consumed = matches!(action, Action::Stop | Action::FollowUp);
    sqlx::query(
        "UPDATE public.conversation_rounds SET status=$3, delivery_state=CASE WHEN $4 THEN 'SKIPPED' ELSE 'PENDING' END,
             control_action=NULL, last_error=NULL, execution_result=$2,
             finished_at=CASE WHEN $4 THEN clock_timestamp() ELSE NULL END,
             lease_token=NULL, lease_owner=NULL, lease_expires_at=NULL
         WHERE id=$1",
    ).bind(round).bind(outcome).bind(action.acknowledged_status()).bind(consumed)
     .execute(&mut **db).await.map_err(storage)?;
    if let Some(lease) = lease {
        let closed = sqlx::query(
            "UPDATE public.conversation_round_attempts SET status=$4, error=NULL, finished_at=clock_timestamp()
             WHERE id=$1 AND round_id=$2 AND lease_token=$3 AND status='CLAIMED'",
        ).bind(attempt.id).bind(round).bind(lease)
         .bind(if consumed { "USER_STOPPED" } else { "USER_PAUSED" })
         .execute(&mut **db).await.map_err(storage)?;
        if closed.rows_affected() != 1 {
            return Err(InferenceError::Forbidden);
        }
    }
    if consumed {
        sqlx::query(
            "UPDATE public.conversation_round_messages SET consumed_at=clock_timestamp()
             WHERE round_id=$1 AND role='input' AND consumed_at IS NULL",
        )
        .bind(round)
        .execute(&mut **db)
        .await
        .map_err(storage)?;
    }
    if !attempt.work_preparation && action != Action::Respond {
        deferred::activate(db, store, round, attempt.id, action).await?;
    }
    Ok(())
}

fn receipt(round_id: Uuid, status: &str, action: Option<&str>) -> Receipt {
    Receipt {
        round_id,
        status: status.into(),
        control_action: action.map(str::to_owned),
    }
}

fn storage(_: sqlx::Error) -> InferenceError {
    InferenceError::Storage
}
