//! Physical inference and terminal projection for one direct Work preparation.

use chrono::{DateTime, Utc};
use serde_json::{Value, json};
use sqlx::PgPool;
use uuid::Uuid;

use crate::{
    app::{
        inference::{
            contracts::{InferenceError, InferenceRequest, Output},
            facade::OutputValidator,
        },
        inference::{
            embedded_limit::{self, LimitError},
            store::{InferenceAuthority, InferenceStore},
        },
        messenger::native_input::{self, Target},
    },
    core::crypto::Encryption,
};

use super::{
    Tx,
    preparation::{
        PREPARATION_WORKER, PURPOSE, WorkObjectiveSeal, authorize_source_in,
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
        seal.round.request_limit,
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
        call: &crate::app::inference::store::CallAdmission<'_>,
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

/// Prepare a new Work from the sealed demand with a new round and lease.
pub(in crate::app::conversation) async fn restart_in(
    db: &mut Tx<'_>,
    store: &InferenceStore,
    previous: Uuid,
    role_id: Option<i32>,
) -> Result<Uuid, InferenceError> {
    let (mut frozen, mut authority) = store.restart_input_in(db, previous)
        .await.map_err(super::super::execution::store_error)?;
    let (mut seal, _) = decode_frozen(previous, &frozen, &authority)?;
    if seal.role_id != role_id {
        return Err(InferenceError::Forbidden);
    }
    let target = lock_target_in(db, &seal, &authority).await?;
    let source = seal.round.round_id;
    let id = Uuid::new_v4();
    let next = Uuid::new_v4();
    let lease = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO public.conversation_rounds (id,room_id,requester_user_id,language,
             driver_code,status,lease_owner,lease_token,lease_expires_at,attempt_count,
             topic_id,contact_memory_item_id,source_round_id)
         SELECT $2,room_id,requester_user_id,language,driver_code,'PREPARING',$3,$4,
             clock_timestamp()+make_interval(secs=>$5),1,topic_id,contact_memory_item_id,id
         FROM public.conversation_rounds WHERE id=$1",
    ).bind(source).bind(id).bind(PREPARATION_WORKER).bind(lease)
        .bind(super::admission::LEASE_SECONDS).execute(&mut **db).await.map_err(storage)?;
    sqlx::query(
        "INSERT INTO public.conversation_round_messages(round_id,message_id,role,sequence)
         VALUES($1,$2,'input',1)",
    ).bind(id).bind(seal.input_id).execute(&mut **db).await.map_err(storage)?;
    sqlx::query(
        "INSERT INTO public.conversation_round_attempts
         (id,round_id,attempt_number,worker_id,lease_token,status,inference_admission)
         SELECT $2,$3,1,worker_id,$4,'CLAIMED',inference_admission
         FROM public.conversation_round_attempts WHERE id=$1",
    ).bind(previous).bind(next).bind(id).bind(lease)
        .execute(&mut **db).await.map_err(storage)?;
    seal.round.round_id = id;
    seal.round.attempt_id = next;
    seal.round.lease_token = lease;
    authority.source_id = Some(format!("round:{id}:attempt:{next}"));
    authority.origin_claim = Some(json!(seal));
    frozen.as_object_mut().ok_or(InferenceError::Storage)?.remove("run_file");
    frozen["run_id"] = json!(id);
    frozen["origin"] = json!(seal.round.origin());
    authorize_source_in(db, &target, &seal, &authority, None).await?;
    super::super::execution::submit_profile(db, store, next, &frozen, &authority, None).await?;
    super::super::activity::notify(db, target.room_id, id).await.map_err(storage)?;
    Ok(id)
}

/// Resume the same authorized objective under the original round budget.
pub(in crate::app::conversation) async fn resume_in(
    db: &mut Tx<'_>,
    store: &InferenceStore,
    previous: Uuid,
    role_id: Option<i32>,
) -> Result<bool, InferenceError> {
    let Some((mut frozen, mut authority, _, _)) = store
        .terminal_in(db, previous)
        .await
        .map_err(super::super::execution::store_error)?
    else {
        return Ok(false);
    };
    let (mut seal, _) = decode_frozen(previous, &frozen, &authority)?;
    if seal.role_id != role_id {
        return Ok(false);
    }
    let target = lock_target_in(db, &seal, &authority).await?;
    let round = &mut seal.round;
    match embedded_limit::enforce(
        db,
        round.round_id,
        round.agent_id,
        round.origin(),
        PURPOSE,
        round.request_limit,
    )
    .await
    {
        Ok(()) => {}
        Err(LimitError::InvalidClaim | LimitError::Exhausted) => return Ok(false),
        Err(LimitError::Storage) => return Err(InferenceError::Storage),
    }
    let next = Uuid::new_v4();
    let lease = Uuid::new_v4();
    let number: Option<i32> = sqlx::query_scalar(
        "UPDATE public.conversation_rounds r SET status='PREPARING',
         attempt_count=attempt_count+1,lease_token=$2,lease_owner=$3,
         lease_expires_at=clock_timestamp()+make_interval(secs=>$4),finished_at=NULL
         WHERE id=$1 AND status='PAUSED' AND control_action IS NULL AND NOT effect_started
           AND r.room_id=$5 AND r.lease_token IS NULL AND r.delivery_state='PENDING'
           AND EXISTS(SELECT FROM public.conversation_round_attempts a WHERE a.id=$6
             AND a.round_id=r.id AND a.attempt_number=r.attempt_count AND a.status='USER_PAUSED')
         RETURNING attempt_count",
    )
    .bind(round.round_id)
    .bind(lease)
    .bind(PREPARATION_WORKER)
    .bind(super::admission::LEASE_SECONDS)
    .bind(target.room_id)
    .bind(previous)
    .fetch_optional(&mut **db)
    .await
    .map_err(storage)?;
    let Some(number) = number else {
        return Ok(false);
    };
    sqlx::query(
        "INSERT INTO public.conversation_round_attempts
         (id,round_id,attempt_number,worker_id,lease_token,status,inference_admission)
         SELECT $2,round_id,$3,worker_id,$4,'CLAIMED',inference_admission
         FROM public.conversation_round_attempts WHERE id=$1",
    )
    .bind(previous)
    .bind(next)
    .bind(number)
    .bind(lease)
    .execute(&mut **db)
    .await
    .map_err(storage)?;
    round.attempt_id = next;
    round.lease_token = lease;
    authority.source_id = Some(format!("round:{}:attempt:{next}", round.round_id));
    authority.origin_claim = Some(json!(seal));
    authorize_source_in(db, &target, &seal, &authority, None).await?;
    // The verified payload is reusable. Its storage pointer belongs only
    // to the previous attempt. Submission writes a fresh immutable payload.
    frozen
        .as_object_mut()
        .ok_or(InferenceError::Storage)?
        .remove("run_file");
    super::super::execution::submit_profile(db, store, next, &frozen, &authority, None).await?;
    Ok(true)
}

pub(crate) async fn project_terminal_in(
    db: &mut Tx<'_>,
    store: &InferenceStore,
    inference_id: Uuid,
    frozen: &Value,
    authority: &InferenceAuthority,
    success: bool,
    result: &crate::app::inference::contracts::AIResult,
    encryption: Option<&Encryption>,
) -> Result<(), InferenceError> {
    let (seal, _) = decode_frozen(inference_id, frozen, authority)?;
    let control_room: Option<Uuid> = sqlx::query_scalar(
        "SELECT room_id FROM public.conversation_rounds WHERE id=$1 AND lease_token=$2
         AND control_action IN ('pause','stop')",
    )
    .bind(seal.round.round_id)
    .bind(seal.round.lease_token)
    .fetch_optional(&mut **db)
    .await
    .map_err(storage)?;
    if let Some(room) = control_room
        && super::super::round_control::lock_control_room(db, room, seal.round.round_id).await?
        && let Some((_, _, _, result)) = store
            .terminal_in(db, inference_id)
            .await
            .map_err(super::super::execution::store_error)?
        && super::super::round_control::finish_requested_control(
            db,
            store,
            room,
            &seal.round,
            authority,
            &result,
        )
        .await?
    {
        return Ok(());
    }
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
    finish_without_work_in(db, &seal, authority).await?;
    if crate::app::incident::reportable(&result.metadata) {
        super::super::execution::capture_round_failure(db, &seal.round, "work_preparation").await;
    }
    Ok(())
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
    native_input::lock_work_target(db, room, requester, seal.input_id)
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
           AND r.status IN ('PREPARING','RUNNING') AND NOT r.effect_started AND r.delivery_state='PENDING'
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
