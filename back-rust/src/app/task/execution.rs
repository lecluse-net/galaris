//! Task-owned admission and readback for one step of agent inference.

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::{PgPool, Postgres, Transaction};
use uuid::Uuid;

use crate::app::{
    agent::{
        contracts::{AIResult, InferenceError, InferenceRequest},
        inference::InferenceFacade,
    },
    llm::{
        embedded_limit::{LimitError, enforce},
        store::{InferenceAuthority, InferenceStore, StoreError},
    },
};

#[cfg(test)]
use super::inference::authorize_task;
use super::inference::{
    PLANNING_OUTPUT_RETRIES, PLANNING_REQUEST_LIMIT, TaskAuthority, TaskClaim, TaskDriver,
    TaskStep, authorize_task_step, has_output_correction, lock_task_parent_in,
};

const SOURCE_KIND: &str = "task";
pub(super) const RECEIPT_KEY: &str = "agent_inference_receipts";

mod claude;
pub(crate) use claude::stream_claude;

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct TaskInferenceProof {
    inference_id: Uuid,
    lease_token: Uuid,
    claim: TaskClaim,
    #[serde(default, skip_serializing_if = "TaskStep::is_execute")]
    step: TaskStep,
}

/// Freeze the dispatcher's structured decision while the native CREATE lease is active.
pub(crate) async fn submit_dispatch_in(
    store: &InferenceStore,
    transaction: &mut Transaction<'_, Postgres>,
    inference_id: Uuid,
    request: &InferenceRequest,
    claim: &TaskClaim,
    expected_lease_token: Uuid,
) -> Result<Uuid, InferenceError> {
    reserve_step(
        store,
        transaction,
        inference_id,
        request,
        claim,
        expected_lease_token,
        TaskStep::Dispatch,
    )
    .await
}

/// Freeze the planner's request against the exact native PLAN attempt.
pub(crate) async fn submit_planning_in(
    store: &InferenceStore,
    transaction: &mut Transaction<'_, Postgres>,
    inference_id: Uuid,
    request: &InferenceRequest,
    claim: &TaskClaim,
    expected_lease_token: Uuid,
) -> Result<Uuid, InferenceError> {
    reserve_step(
        store,
        transaction,
        inference_id,
        request,
        claim,
        expected_lease_token,
        TaskStep::Planning,
    )
    .await
}

pub(crate) async fn submit_synthesis_in(
    store: &InferenceStore,
    transaction: &mut Transaction<'_, Postgres>,
    inference_id: Uuid,
    request: &InferenceRequest,
    claim: &TaskClaim,
    expected_lease_token: Uuid,
) -> Result<Uuid, InferenceError> {
    reserve_step(
        store,
        transaction,
        inference_id,
        request,
        claim,
        expected_lease_token,
        TaskStep::Synthesis,
    )
    .await
}

pub(crate) struct TaskCallScope {
    pub task_id: Uuid,
    pub task_attempt_id: Uuid,
    pub agent_id: i32,
    pub lease_token: Uuid,
    pub output_validator: Option<crate::app::agent::inference::OutputValidator>,
}

/// Freeze a step while the caller owns the Task lease. The caller reuses the
/// same inference ID after an uncertain submission commit.
pub(crate) async fn submit_in(
    store: &InferenceStore,
    transaction: &mut Transaction<'_, Postgres>,
    inference_id: Uuid,
    request: &InferenceRequest,
    claim: &TaskClaim,
    expected_lease_token: Uuid,
) -> Result<Uuid, InferenceError> {
    if claim.driver != TaskDriver::Internal {
        return Err(InferenceError::Unavailable(
            "This Task uses its own agent harness.",
        ));
    }
    reserve_operation(
        store,
        transaction,
        inference_id,
        request,
        claim,
        expected_lease_token,
    )
    .await
}

pub(super) async fn reserve_operation(
    store: &InferenceStore,
    transaction: &mut Transaction<'_, Postgres>,
    inference_id: Uuid,
    request: &InferenceRequest,
    claim: &TaskClaim,
    expected_lease_token: Uuid,
) -> Result<Uuid, InferenceError> {
    reserve_step(
        store,
        transaction,
        inference_id,
        request,
        claim,
        expected_lease_token,
        TaskStep::Execute,
    )
    .await
}

async fn reserve_step(
    store: &InferenceStore,
    transaction: &mut Transaction<'_, Postgres>,
    inference_id: Uuid,
    request: &InferenceRequest,
    claim: &TaskClaim,
    expected_lease_token: Uuid,
    step: TaskStep,
) -> Result<Uuid, InferenceError> {
    InferenceFacade::validate(request)?;
    if inference_id.is_nil()
        || expected_lease_token.is_nil()
        || !claim.permits_step(request, step)
        || (step == TaskStep::Planning && has_output_correction(request))
    {
        return Err(InferenceError::Forbidden);
    }
    let active = authorize_task_step(transaction, claim, step).await?;
    if active.lease_token != expected_lease_token
        || active
            .phase_inference_id
            .is_some_and(|id| id != inference_id)
    {
        return Err(InferenceError::Forbidden);
    }
    let proof = TaskInferenceProof {
        inference_id,
        lease_token: active.lease_token,
        claim: claim.clone(),
        step,
    };
    let authority = InferenceAuthority {
        requester_user_id: active.requester_user_id,
        source_kind: Some(SOURCE_KIND.into()),
        source_id: Some(claim.task_id.to_string()),
        origin_claim: Some(serde_json::to_value(proof).map_err(|_| InferenceError::Storage)?),
        manual_driver: claim.driver == TaskDriver::ClaudeEmbedded,
        ..InferenceAuthority::default()
    };
    let mut frozen = serde_json::to_value(request).map_err(|_| InferenceError::Storage)?;
    frozen["agent_id"] = json!(claim.agent_id);
    match step {
        TaskStep::Execute => {}
        TaskStep::Dispatch | TaskStep::Synthesis => {
            frozen["api_request"] =
                json!({"request_limit": active.request_limit, "output_retries": 0});
        }
        TaskStep::Planning => {
            frozen["api_request"] = planning_retry_limits();
        }
    }
    store
        .create_in(transaction, inference_id, &frozen, &authority, false)
        .await
        .map_err(store_error)
}

/// Run inside the physical admission transaction, before recording the provider
/// call. The shared run allowance counts calls across Task attempts.
pub(crate) async fn authorize_call(
    transaction: &mut Transaction<'_, Postgres>,
    inference_id: Uuid,
    request: &InferenceRequest,
    authority: &InferenceAuthority,
) -> Result<TaskCallScope, InferenceError> {
    let proof = bound_proof(inference_id, request, authority)?;
    if authority.manual_driver {
        return Err(InferenceError::Forbidden);
    }
    let active = active_proof(transaction, &proof, authority).await?;
    enforce(
        transaction,
        request.run_id,
        proof.claim.agent_id,
        request.origin,
        &request.purpose,
        active.request_limit,
    )
    .await
    .map_err(|error| match error {
        LimitError::InvalidClaim => InferenceError::Forbidden,
        LimitError::Exhausted => InferenceError::BudgetExhausted,
        LimitError::Storage => InferenceError::Storage,
    })?;
    Ok(TaskCallScope {
        task_id: proof.claim.task_id,
        task_attempt_id: proof.claim.attempt_id,
        agent_id: proof.claim.agent_id,
        lease_token: proof.lease_token,
        output_validator: active
            .planning_limits
            .map(super::native_plan::planner_output_validation::validator),
    })
}

/// Check the owner again while the call is streaming. The Task worker alone
/// renews its lease. This recheck does not claim another model request.
pub(crate) async fn check_in_flight(
    pool: &PgPool,
    inference_id: Uuid,
    request: &InferenceRequest,
    authority: &InferenceAuthority,
) -> Result<(), InferenceError> {
    let mut transaction = pool.begin().await.map_err(|_| InferenceError::Storage)?;
    check_in_flight_in(&mut transaction, inference_id, request, authority).await?;
    transaction
        .commit()
        .await
        .map_err(|_| InferenceError::Storage)
}

pub(crate) async fn check_in_flight_in(
    transaction: &mut Transaction<'_, Postgres>,
    inference_id: Uuid,
    request: &InferenceRequest,
    authority: &InferenceAuthority,
) -> Result<(), InferenceError> {
    let proof = bound_proof(inference_id, request, authority)?;
    active_proof(transaction, &proof, authority).await?;
    Ok(())
}

/// Read the canonical result and acknowledge it on the active Task attempt.
/// The Task workflow still owns tool dispatch, completion, and accumulated cost.
pub(crate) async fn record_outcome(
    store: &InferenceStore,
    transaction: &mut Transaction<'_, Postgres>,
    inference_id: Uuid,
    expected_lease_token: Uuid,
) -> Result<Option<AIResult>, InferenceError> {
    let Some((request, authority, state, result)) = store
        .terminal_in(transaction, inference_id)
        .await
        .map_err(store_error)?
    else {
        return Ok(None);
    };
    let request = serde_json::from_value(request).map_err(|_| InferenceError::Storage)?;
    let proof = bound_proof(inference_id, &request, &authority)?;
    if proof.lease_token != expected_lease_token {
        return Err(InferenceError::Forbidden);
    }
    lock_task_parent_in(transaction, proof.claim.task_id).await?;
    lock_task(transaction, proof.claim.task_id).await?;
    let active = active_proof(transaction, &proof, &authority).await?;

    // Keep only the receipt on Task. AIResult and its messages remain in the
    // inference journal and are available even if a stale Task lease rejects it.
    let path = [RECEIPT_KEY.to_owned(), inference_id.to_string()];
    let receipt = json!({"run_id": proof.claim.run_id, "status": state});
    let existing = sqlx::query_scalar::<_, Option<Value>>(
        "SELECT data #> $2::text[] FROM public.task_attempts WHERE id=$1",
    )
    .bind(proof.claim.attempt_id)
    .bind(&path[..])
    .fetch_one(&mut **transaction)
    .await
    .map_err(|_| InferenceError::Storage)?;
    if let Some(existing) = existing {
        return if existing == receipt {
            Ok(Some(result))
        } else {
            Err(InferenceError::Protocol(
                "A Task inference receipt is immutable.",
            ))
        };
    }
    let updated = sqlx::query(
        "UPDATE public.task_attempts SET data = jsonb_set(
            data, ARRAY[$2::text], COALESCE(data->$2, '{}'::jsonb) || jsonb_build_object($3::text,$4::jsonb)
         ) || jsonb_build_object('runtime_activity', jsonb_build_object('run_id',$5::uuid,'at',clock_timestamp()))
         WHERE id=$1 AND lease_token=$6
           AND $7::timestamptz > clock_timestamp()
           AND (data->$2 IS NULL OR jsonb_typeof(data->$2)='object')",
    )
    .bind(proof.claim.attempt_id)
    .bind(RECEIPT_KEY)
    .bind(inference_id.to_string())
    .bind(receipt)
    .bind(proof.claim.run_id)
    .bind(proof.lease_token)
    .bind(active.lease_until)
    .execute(&mut **transaction)
    .await
    .map_err(|_| InferenceError::Storage)?;
    if updated.rows_affected() != 1 {
        return Err(InferenceError::Forbidden);
    }
    Ok(Some(result))
}

fn bound_proof(
    inference_id: Uuid,
    request: &InferenceRequest,
    authority: &InferenceAuthority,
) -> Result<TaskInferenceProof, InferenceError> {
    let proof: TaskInferenceProof = serde_json::from_value(
        authority
            .origin_claim
            .clone()
            .ok_or(InferenceError::Forbidden)?,
    )
    .map_err(|_| InferenceError::Forbidden)?;
    if authority.source_kind.as_deref() != Some(SOURCE_KIND)
        || authority.source_id.as_deref() != Some(proof.claim.task_id.to_string().as_str())
        || proof.inference_id != inference_id
        || proof.lease_token.is_nil()
        || authority.manual_driver != (proof.claim.driver == TaskDriver::ClaudeEmbedded)
        || (matches!(proof.step, TaskStep::Planning | TaskStep::Synthesis)
            && (authority.requester_user_id.is_none()
                || authority.authenticated_direct
                || authority.messenger_origin
                || authority.scheduled_worker.is_some()))
        || !proof.claim.permits_step(request, proof.step)
    {
        return Err(InferenceError::Forbidden);
    }
    Ok(proof)
}

fn planning_retry_limits() -> Value {
    json!({"request_limit": PLANNING_REQUEST_LIMIT, "output_retries": PLANNING_OUTPUT_RETRIES})
}

/// Identify the only source-owned Task operation eligible for structured
/// output correction. The frozen request has no correction history. A later
/// physical call uses a journal ticket while Task revalidates the live lease.
pub(crate) fn is_planning_operation(
    inference_id: Uuid,
    frozen: &Value,
    authority: &InferenceAuthority,
) -> bool {
    if inference_id.is_nil() {
        return false;
    }
    let Ok(request) = InferenceRequest::deserialize(frozen) else {
        return false;
    };
    bound_proof(inference_id, &request, authority).is_ok_and(|proof| {
        proof.step == TaskStep::Planning
            && frozen["agent_id"] == json!(proof.claim.agent_id)
            && frozen["api_request"] == planning_retry_limits()
            && !has_output_correction(&request)
    })
}

async fn active_proof(
    transaction: &mut Transaction<'_, Postgres>,
    proof: &TaskInferenceProof,
    authority: &InferenceAuthority,
) -> Result<TaskAuthority, InferenceError> {
    let active = authorize_task_step(transaction, &proof.claim, proof.step).await?;
    if active.lease_token != proof.lease_token
        || active.requester_user_id != authority.requester_user_id
        || active
            .phase_inference_id
            .is_some_and(|id| id != proof.inference_id)
    {
        return Err(InferenceError::Forbidden);
    }
    Ok(active)
}

async fn lock_task(
    transaction: &mut Transaction<'_, Postgres>,
    task_id: Uuid,
) -> Result<(), InferenceError> {
    sqlx::query_scalar::<_, Uuid>("SELECT id FROM public.tasks WHERE id=$1 FOR NO KEY UPDATE")
        .bind(task_id)
        .fetch_optional(&mut **transaction)
        .await
        .map_err(|_| InferenceError::Storage)?
        .map(|_| ())
        .ok_or(InferenceError::Forbidden)
}

fn store_error(error: StoreError) -> InferenceError {
    match error {
        StoreError::NotFound | StoreError::LostLease => InferenceError::Forbidden,
        StoreError::Conflict(message) | StoreError::InvalidRequest(message) => {
            InferenceError::InvalidRequest(message)
        }
        StoreError::Admission(error) => error.inference_error(),
        StoreError::Database(_) => InferenceError::Storage,
    }
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod planning_tests {
    use super::*;
    use crate::app::agent::contracts::ModelParameters;

    #[test]
    fn correction_eligibility_requires_the_exact_frozen_planning_operation() {
        let claim = TaskClaim {
            task_id: Uuid::new_v4(),
            attempt_id: Uuid::new_v4(),
            run_id: Uuid::new_v4(),
            agent_id: 1,
            model_id: 2,
            model_code: "synthetic-planner".into(),
            reasoning_effort: None,
            executor_profile_effort: Some("high".into()),
            request_limit: Some(PLANNING_REQUEST_LIMIT),
            driver: TaskDriver::Internal,
        };
        let request = InferenceRequest {
            run_id: claim.run_id,
            origin: claim.origin(),
            llm_id: claim.model_id,
            prompt: "Plan the synthetic task.".into(),
            system_prompt: String::new(),
            history: Vec::new(),
            parameters: ModelParameters {
                temperature: Some(0.0),
                ..Default::default()
            },
            output: crate::app::task::native_plan::planning_output(),
            purpose: "agent.planning".into(),
            deadline_seconds: None,
        };
        let mut frozen = json!(request);
        frozen["agent_id"] = json!(claim.agent_id);
        frozen["api_request"] = planning_retry_limits();
        let inference_id = Uuid::new_v4();
        let mut authority = InferenceAuthority {
            requester_user_id: Some(3),
            source_kind: Some(SOURCE_KIND.into()),
            source_id: Some(claim.task_id.to_string()),
            origin_claim: Some(json!(TaskInferenceProof {
                inference_id,
                lease_token: Uuid::new_v4(),
                claim,
                step: TaskStep::Planning,
            })),
            ..Default::default()
        };
        assert!(is_planning_operation(inference_id, &frozen, &authority));
        assert!(!is_planning_operation(Uuid::new_v4(), &frozen, &authority));
        authority.messenger_origin = true;
        assert!(!is_planning_operation(inference_id, &frozen, &authority));
        authority.messenger_origin = false;
        frozen["api_request"]["output_retries"] = json!(3);
        assert!(!is_planning_operation(inference_id, &frozen, &authority));
        frozen["api_request"] = planning_retry_limits();
        frozen["history"] =
            json!([{"role":"output_retry_feedback","content":"Unverified correction."}]);
        assert!(!is_planning_operation(inference_id, &frozen, &authority));
    }
}
