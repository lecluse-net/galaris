//! Control an exact, effect-free native Chat round before Messenger delivery.

use serde::Serialize;
use serde_json::{Value, json};
use sqlx::{FromRow, Postgres, Transaction};
use uuid::Uuid;

use super::{
    execution::{self, NATIVE_TEXT_WORKER, OriginClaim},
    inference::RoundClaim,
    work_command::{PREPARATION_PURPOSE, PREPARATION_WORKER, worker as work_preparation},
};
use crate::app::{
    harness::contracts::{AIResult, InferenceError, InferenceRequest},
    llm::{
        embedded_limit::{self, LimitError},
        store::{InferenceAuthority, InferenceStore},
    },
};

pub(super) mod deferred;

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
    Pause,
    Stop,
    Resume,
}

impl Action {
    const fn code(self) -> &'static str {
        match self {
            Self::Pause => "pause",
            Self::Stop => "stop",
            Self::Resume => "resume",
        }
    }

    const fn acknowledged_status(self) -> &'static str {
        match self {
            Self::Pause => "PAUSED",
            Self::Stop => "CANCELLED",
            Self::Resume => "CLAIMED",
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
}

// The activity view can advertise this control only for the same kind of
// source we can stop, and leaves pending/terminal operations to their owners.
pub(super) const STOPPABLE: &str = "r.driver_code='internal' AND r.voice_session_id IS NULL
    AND r.delivery_state='PENDING' AND NOT r.effect_started AND NOT r.contact_authorization_pending
    AND r.encrypted_checkpoint IS NULL AND r.process_launch_admission IS NULL AND r.process_preparations IS NULL
    AND NOT EXISTS (SELECT FROM public.conversation_round_messages l WHERE l.round_id=r.id AND l.role='output')";

pub(super) const NATIVE_ATTEMPT_FROM: &str = "FROM public.conversation_round_attempts a
        JOIN public.llm_inferences i ON i.id=a.id AND i.requester_user_id=r.requester_user_id
             AND i.authority->>'source_kind'='conversation' AND i.authority->>'source_id'=concat('round:',r.id,':attempt:',a.id)
             AND i.request#>>'{origin,kind}'='conversation' AND i.request#>>'{origin,round_id}'=r.id::text
             AND i.authority->'manual_driver' IS DISTINCT FROM 'true'::jsonb";

pub(super) const NATIVE_ATTEMPT_WHERE: &str = "a.round_id=r.id AND a.attempt_number=r.attempt_count
          AND NOT (a.inference_admission ? 'native_effect')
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
    let controls = sqlx::query_as::<_, (bool, bool)>(&format!(
        "SELECT coalesce(i.authority#>'{{approval_batch,settled}}'='false'::jsonb
                    AND r.control_action IS NULL AND r.status IN ('CLAIMED','RUNNING'),false)
                  OR coalesce(({STOPPABLE}) AND NOT (a.inference_admission ? 'native_effect')
                    AND NOT (i.authority ? 'conversation_image') AND r.control_action IS NULL,false),
                coalesce(({STOPPABLE}) AND NOT (a.inference_admission ? 'native_effect'),false)
         FROM public.llm_inferences i
         JOIN public.conversation_round_attempts a ON a.id=i.id
         JOIN public.conversation_rounds r ON r.id=a.round_id AND a.attempt_number=r.attempt_count
         WHERE i.id=$1 AND i.request->>'purpose'='conversation.text'
           AND ((r.status IN ('CLAIMED','RUNNING') AND a.status='CLAIMED' AND a.lease_token=r.lease_token)
                OR (r.status IN ('FROZEN','PAUSED') AND r.lease_token IS NULL))"
    )).bind(inference).fetch_optional(&mut **db).await?;
    Ok(controls.unwrap_or_default())
}

async fn lock_round(
    db: &mut Tx<'_>,
    room: Uuid,
    round: Uuid,
    pending_only: bool,
) -> Result<Option<Round>, InferenceError> {
    sqlx::query_as::<_, Round>(&format!(
        "SELECT r.status,r.control_action,r.attempt_count,r.lease_token,r.requester_user_id,({STOPPABLE}) AS stoppable
         FROM public.conversation_rounds r WHERE r.id=$1 AND r.room_id=$2 AND r.voice_session_id IS NULL
           AND (NOT $3 OR r.control_action IN ('stop','pause'))
         FOR UPDATE OF r",
    )).bind(round).bind(room).bind(pending_only).fetch_optional(&mut **db).await.map_err(storage)
}

async fn attempt(
    db: &mut Tx<'_>,
    room: Uuid,
    round: Uuid,
) -> Result<Option<NativeAttempt>, InferenceError> {
    sqlx::query_as::<_, NativeAttempt>(&format!(
        "SELECT attempt.id,attempt.lease_token,attempt.origin_claim,attempt.input_ids,attempt.image_input,attempt.work_preparation
         FROM public.conversation_rounds r JOIN LATERAL (
             SELECT a.id,a.lease_token,i.authority->'origin_claim' AS origin_claim,inputs.ids AS input_ids,
                    i.authority ? 'conversation_image' AS image_input,
                    (i.request->>'purpose'='conversation.work_objective') AS work_preparation
             {NATIVE_ATTEMPT_FROM} {NATIVE_INPUT_LINKS} WHERE {NATIVE_ATTEMPT_WHERE}
         ) attempt ON true WHERE r.id=$1 AND r.room_id=$2",
    ))
    .bind(round)
    .bind(room)
    .bind(NATIVE_TEXT_WORKER)
    .bind(PREPARATION_WORKER)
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
    let Some(attempt) = attempt(db, room_id, round_id).await? else {
        return Ok(Control::Unavailable);
    };
    // Image inputs and Work preparations retain the authority of the original
    // request. They support stopping while running.
    if (attempt.image_input || attempt.work_preparation) && action != Action::Stop {
        return Ok(Control::Unavailable);
    }
    if action == Action::Resume {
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
    if action == Action::Pause && round.control_action.is_none() {
        let OriginClaim::Round(claim) = serde_json::from_value(attempt.origin_claim.clone())
            .map_err(|_| InferenceError::Storage)?
        else {
            return Ok(Control::Unavailable);
        };
        if !has_resume_budget(db, &claim).await? {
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
        crate::app::llm::store::profile_controls::round_changed(db, attempt.id).await?;
    }
    if let Some((request, authority, _, result)) = store
        .terminal_in(db, attempt.id)
        .await
        .map_err(|_| InferenceError::Storage)?
    {
        if !matches_authority(&attempt, &authority) {
            return Ok(Control::Unavailable);
        }
        if attempt.work_preparation {
            work_preparation::project_terminal_in(
                db, store, attempt.id, &request, &authority, false, None,
            )
            .await?;
        } else {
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
         JOIN public.conversation_rounds t ON t.id=$2 AND t.room_id=r.id AND t.control_action IN ('stop','pause')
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
    let Some(attempt) = attempt(db, room, claim.round_id).await? else {
        return Ok(false);
    };
    if attempt.id != claim.attempt_id || !matches_authority(&attempt, authority) {
        return Ok(false);
    }
    let action = if round.control_action.as_deref() == Some("pause") {
        Action::Pause
    } else {
        Action::Stop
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
    let native = attempt(db, room, id).await?;
    Ok(native
        .filter(|attempt| {
            !attempt.image_input
                && !attempt.work_preparation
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
    let Some(attempt) = attempt(db, room, id).await? else {
        return Ok(None);
    };
    if attempt.image_input || attempt.work_preparation {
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
        ("CLAIMED" | "RUNNING", Some("pause"), Some(lease)) if lease == attempt.lease_token => {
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
    if !matches_authority(attempt, &authority) {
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
        || super::text_admission::deep_pending(db, room_id)
            .await
            .map_err(storage)?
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
    let Some((request, mut claim, authority)) = frozen_pause(db, store, round_id, &attempt).await?
    else {
        return Ok(Control::Unavailable);
    };
    if !has_resume_budget(db, &claim).await? {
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

async fn has_resume_budget(db: &mut Tx<'_>, claim: &RoundClaim) -> Result<bool, InferenceError> {
    match embedded_limit::enforce(
        db,
        claim.round_id,
        claim.agent_id,
        claim.origin(),
        "conversation.text",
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
    sqlx::query(
        "UPDATE public.conversation_rounds SET status=$3, delivery_state=CASE WHEN $4 THEN 'SKIPPED' ELSE 'PENDING' END,
             control_action=NULL, last_error=NULL, execution_result=$2,
             finished_at=CASE WHEN $4 THEN clock_timestamp() ELSE NULL END,
             lease_token=NULL, lease_owner=NULL, lease_expires_at=NULL
         WHERE id=$1",
    ).bind(round).bind(outcome).bind(action.acknowledged_status()).bind(action == Action::Stop)
     .execute(&mut **db).await.map_err(storage)?;
    if let Some(lease) = lease {
        let closed = sqlx::query(
            "UPDATE public.conversation_round_attempts SET status=$4, error=NULL, finished_at=clock_timestamp()
             WHERE id=$1 AND round_id=$2 AND lease_token=$3 AND status='CLAIMED'",
        ).bind(attempt.id).bind(round).bind(lease)
         .bind(if action == Action::Stop { "USER_STOPPED" } else { "USER_PAUSED" })
         .execute(&mut **db).await.map_err(storage)?;
        if closed.rows_affected() != 1 {
            return Err(InferenceError::Forbidden);
        }
    }
    if action == Action::Stop {
        sqlx::query(
            "UPDATE public.conversation_round_messages SET consumed_at=clock_timestamp()
             WHERE round_id=$1 AND role='input' AND consumed_at IS NULL",
        )
        .bind(round)
        .execute(&mut **db)
        .await
        .map_err(storage)?;
    }
    deferred::activate(db, store, round, attempt.id, action).await?;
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
