//! Physical inference and terminal projection for one direct Work preparation.

use chrono::{DateTime, Utc};
use serde_json::{Value, json};
use sqlx::PgPool;
use uuid::Uuid;

use crate::{
    app::{
        harness::{
            contracts::{InferenceError, InferenceRequest, Output},
            inference::OutputValidator,
        },
        llm::{
            embedded_limit::{self, LimitError},
            store::{InferenceAuthority, InferenceStore},
        },
        messenger::native_input::{self, Target},
    },
    core::params::crypto::Encryption,
};

use super::{
    Tx,
    preparation::{
        PREPARATION_WORKER, PURPOSE, REQUEST_LIMIT, WorkObjectiveSeal, authorize_source_in,
        decode_frozen, validate_candidate,
    },
    settle_prepared_in,
};

pub(crate) struct CallScope {
    pub agent_id: i32,
    pub round_id: Uuid,
    pub lease_until: DateTime<Utc>,
    pub output_validator: OutputValidator,
}

pub(crate) const WORKER: &str = PREPARATION_WORKER;

pub(crate) fn is_preparation_purpose(purpose: &str) -> bool {
    purpose == PURPOSE
}

pub(crate) fn is_preparation_operation(
    inference_id: Uuid,
    frozen: &Value,
    authority: &InferenceAuthority,
) -> bool {
    decode_frozen(inference_id, frozen, authority).is_ok()
}

pub(crate) async fn authorize_call_in(
    db: &mut Tx<'_>,
    inference_id: Uuid,
    physical: &InferenceRequest,
    frozen: &Value,
    authority: &InferenceAuthority,
) -> Result<CallScope, InferenceError> {
    let (seal, mut request) = decode_frozen(inference_id, frozen, authority)?;
    if physical.llm_id != request.llm_id
        && let Some(secondary) = &authority.profile_fallback
    {
        secondary.apply_to(&mut request);
    }
    // The correction ticket may only extend the physical history. The logical
    // request, including the selected model and output contract, stays frozen.
    if physical.origin != request.origin
        || physical.run_id != request.run_id
        || physical.llm_id != request.llm_id
        || physical.purpose != request.purpose
        || physical.prompt != request.prompt
        || physical.system_prompt != request.system_prompt
        || physical.parameters.temperature != request.parameters.temperature
        || physical.parameters.max_output_tokens != request.parameters.max_output_tokens
        || physical.parameters.top_p != request.parameters.top_p
        || physical.parameters.additional != request.parameters.additional
        || !matches!((&physical.output, &request.output),
                     (Output::ToolJson {name, schema}, Output::ToolJson {name: frozen_name, schema: frozen_schema})
                         if name == frozen_name && schema == frozen_schema)
    {
        return Err(InferenceError::Forbidden);
    }
    let target = lock_target_in(db, &seal, authority).await?;
    let (source, _) = authorize_source_in(db, &target, &seal, authority, None).await?;
    let lease_until = source.lease_until.ok_or(InferenceError::Forbidden)?;
    embedded_limit::enforce(
        db,
        request.run_id,
        seal.round.agent_id,
        request.origin,
        PURPOSE,
        Some(REQUEST_LIMIT),
    )
    .await
    .map_err(|error| match error {
        LimitError::InvalidClaim => InferenceError::Forbidden,
        LimitError::Exhausted => InferenceError::BudgetExhausted,
        LimitError::Storage => InferenceError::Storage,
    })?;
    Ok(CallScope {
        agent_id: seal.round.agent_id,
        round_id: seal.round.round_id,
        lease_until,
        output_validator: Box::new(validate_candidate),
    })
}

/// Only a live direct request may open the requester's personal connection.
/// A preparation has a conversation lease and no Work or Work attempt yet.
#[derive(Clone, PartialEq, Eq)]
pub(crate) struct ObjectiveSource {
    round: crate::app::conversation::inference::RoundClaim,
    input: Uuid,
    requester: i32,
}

impl ObjectiveSource {
    pub(crate) fn requester(&self) -> i32 {
        self.requester
    }

    pub(crate) fn round_id(&self) -> Uuid {
        self.round.round_id
    }

    pub(crate) fn matches_journal(
        &self,
        inference: Uuid,
        frozen: &Value,
        authority: &InferenceAuthority,
        call: &crate::app::llm::store::CallAdmission<'_>,
    ) -> bool {
        authority.requester_user_id == Some(self.requester)
            && call.agent_id == Some(self.round.agent_id)
            && (call.llm_id == self.round.model_id
                || authority
                    .profile_fallback
                    .as_ref()
                    .is_some_and(|model| call.llm_id == model.llm_id))
            && call.run_id == self.round.round_id
            && call.conversation_round_id == Some(self.round.round_id)
            && call.purpose == PURPOSE
            && call.priority == 1
            && call.work_id.is_none()
            && call.work_attempt_id.is_none()
            && decode_frozen(inference, frozen, authority)
                .is_ok_and(|(seal, _)| seal.round == self.round && seal.input_id == self.input)
    }
}

pub(crate) async fn check_in_flight(
    pool: &PgPool,
    inference_id: Uuid,
    frozen: &Value,
    authority: &InferenceAuthority,
) -> Result<ObjectiveSource, InferenceError> {
    let (seal, _) = decode_frozen(inference_id, frozen, authority)?;
    let mut db = pool.begin().await.map_err(storage)?;
    let target = lock_target_in(&mut db, &seal, authority).await?;
    authorize_source_in(&mut db, &target, &seal, authority, None).await?;
    let changed = sqlx::query(
        "UPDATE public.conversation_rounds SET lease_expires_at =
             GREATEST(lease_expires_at,clock_timestamp()+make_interval(secs=>$3::integer))
         WHERE id=$1 AND lease_token=$2 AND lease_expires_at>clock_timestamp()",
    )
    .bind(seal.round.round_id)
    .bind(seal.round.lease_token)
    .bind(super::super::execution::LEASE_SECONDS)
    .execute(&mut *db)
    .await
    .map_err(storage)?;
    if changed.rows_affected() != 1 {
        return Err(InferenceError::Forbidden);
    }
    db.commit().await.map_err(storage)?;
    Ok(ObjectiveSource {
        round: seal.round,
        input: seal.input_id,
        requester: target.requester,
    })
}

pub(crate) async fn project_terminal_in(
    db: &mut Tx<'_>,
    store: &InferenceStore,
    inference_id: Uuid,
    frozen: &Value,
    authority: &InferenceAuthority,
    success: bool,
    encryption: Option<&Encryption>,
) -> Result<(), InferenceError> {
    let (seal, _) = decode_frozen(inference_id, frozen, authority)?;
    if success {
        let settled = match lock_target_in(db, &seal, authority).await {
            Ok(target) => settle_prepared_in(db, store, &target, inference_id, encryption)
                .await
                .map(|_| ()),
            Err(error) => Err(error),
        };
        match settled {
            Ok(()) => return Ok(()),
            Err(InferenceError::Storage) => return Err(InferenceError::Storage),
            Err(_) => {}
        }
    }
    finish_without_work_in(db, &seal, authority).await
}

async fn lock_target_in(
    db: &mut Tx<'_>,
    seal: &WorkObjectiveSeal,
    authority: &InferenceAuthority,
) -> Result<Target, InferenceError> {
    let requester = authority
        .requester_user_id
        .ok_or(InferenceError::Forbidden)?;
    let room: Uuid = sqlx::query_scalar(
        "SELECT room_id FROM public.conversation_rounds WHERE id=$1 AND requester_user_id=$2",
    )
    .bind(seal.round.round_id)
    .bind(requester)
    .fetch_optional(&mut **db)
    .await
    .map_err(storage)?
    .ok_or(InferenceError::Forbidden)?;
    native_input::lock_target(db, room, requester)
        .await?
        .ok_or(InferenceError::Forbidden)
}

/// A failed preparation may close its own attempt after a permission change
/// or lease expiry, but it never creates a Work or writes a Messenger reply.
async fn finish_without_work_in(
    db: &mut Tx<'_>,
    seal: &WorkObjectiveSeal,
    authority: &InferenceAuthority,
) -> Result<(), InferenceError> {
    let round = &seal.round;
    let active_room: Option<Uuid> = sqlx::query_scalar(
        "SELECT room.id FROM public.messenger_rooms room
         JOIN public.conversation_rounds r ON r.room_id=room.id
         WHERE r.id=$1 AND r.requester_user_id=$2 FOR NO KEY UPDATE OF room",
    )
    .bind(round.round_id)
    .bind(authority.requester_user_id)
    .fetch_optional(&mut **db)
    .await
    .map_err(storage)?;
    let Some(room) = active_room else {
        return Ok(());
    };
    let status: Option<String> = sqlx::query_scalar(
        "UPDATE public.conversation_rounds r
         SET status=CASE WHEN r.control_action='stop' THEN 'CANCELLED'
                         WHEN EXISTS (SELECT FROM public.conversation_rounds next
                                      WHERE next.room_id=r.room_id AND next.voice_session_id IS NULL
                                        AND next.status='FROZEN') THEN 'SUPERSEDED'
                         ELSE 'ERROR_RESOLVED' END,
             delivery_state='SKIPPED',execution_result=$6,finished_at=clock_timestamp(),
             last_error=CASE WHEN r.control_action='stop' THEN NULL ELSE 'The Work could not be prepared.' END,
             control_action=NULL,lease_token=NULL,lease_owner=NULL,lease_expires_at=NULL
         WHERE r.id=$1 AND r.room_id=$2 AND r.lease_token=$3 AND r.lease_owner=$4
           AND r.status='RUNNING' AND NOT r.effect_started AND r.delivery_state='PENDING'
           AND EXISTS (SELECT FROM public.conversation_round_attempts a
                       WHERE a.round_id=r.id AND a.id=$5 AND a.worker_id=$4 AND a.lease_token=$3
                         AND a.status='CLAIMED' AND a.finished_at IS NULL AND a.attempt_number=r.attempt_count)
         RETURNING status",
    )
    .bind(round.round_id)
    .bind(room)
    .bind(round.lease_token)
    .bind(PREPARATION_WORKER)
    .bind(round.attempt_id)
    .bind(json!({"schema_version":"galaris.execution-result/v1", "success":false,
        "result":"", "messages":[],
        "metadata":{"purpose":PURPOSE,"error":"The Work could not be prepared."}}))
    .fetch_optional(&mut **db)
    .await
    .map_err(storage)?;
    let Some(status) = status else { return Ok(()) };
    let attempt_status = match status.as_str() {
        "CANCELLED" => "USER_STOPPED",
        "SUPERSEDED" => "SUPERSEDED",
        _ => "ERROR",
    };
    let changed = sqlx::query(
        "UPDATE public.conversation_round_attempts SET status=$4,finished_at=clock_timestamp()
         WHERE id=$1 AND round_id=$2 AND lease_token=$3 AND status='CLAIMED' AND finished_at IS NULL",
    )
    .bind(round.attempt_id)
    .bind(round.round_id)
    .bind(round.lease_token)
    .bind(attempt_status)
    .execute(&mut **db)
    .await
    .map_err(storage)?;
    if changed.rows_affected() != 1 {
        return Err(InferenceError::Storage);
    }
    sqlx::query(
        "UPDATE public.conversation_round_messages SET consumed_at=clock_timestamp()
         WHERE round_id=$1 AND message_id=$2 AND role='input' AND consumed_at IS NULL",
    )
    .bind(round.round_id)
    .bind(seal.input_id)
    .execute(&mut **db)
    .await
    .map_err(storage)?;
    Ok(())
}

fn storage(_: sqlx::Error) -> InferenceError {
    InferenceError::Storage
}
