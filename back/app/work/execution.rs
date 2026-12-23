//! Work-owned admission and readback for one step of agent inference.

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::{PgPool, Postgres, Transaction};
use uuid::Uuid;

use crate::app::{
    agent::execution::{self, Profile},
    dispatch::{DispatchChoice, DispatchSelection, DriverPolicy, WorkConstraints, work_dispatch},
    harness::{
        contracts::{AIResult, InferenceError, InferenceRequest},
        inference::InferenceFacade,
    },
    llm::{
        embedded_limit::{LimitError, enforce},
        model_admission::decision::DecisionProfileBinding,
        store::{CallAdmission, InferenceAuthority, InferenceStore, StoreError},
    },
};

#[cfg(test)]
use super::inference::authorize_work;
use super::inference::{
    PLANNING_OUTPUT_RETRIES, PLANNING_REQUEST_LIMIT, WorkAuthority, WorkClaim, WorkDriver,
    WorkStep, authorize_step_in, has_output_correction, lock_work_parent_in,
};

const SOURCE_KIND: &str = "work";
pub(super) const RECEIPT_KEY: &str = "agent_inference_receipts";

mod approval;
pub(crate) mod checkpoint;
mod claude;
pub(crate) use approval::{
    ToolWait, WaitingTool, approval_room, parked_tool, suspend_for_tool, verified_tools,
    verify_publication, waiting_tool,
};
pub(crate) use claude::stream_claude;

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct WorkInferenceProof {
    inference_id: Uuid,
    lease_token: Uuid,
    claim: WorkClaim,
    #[serde(default, skip_serializing_if = "WorkStep::is_execute")]
    step: WorkStep,
}

/// Freeze the dispatcher's structured decision while the native CREATE lease is active.
pub(crate) async fn submit_dispatch_in(
    store: &InferenceStore,
    transaction: &mut Transaction<'_, Postgres>,
    inference_id: Uuid,
    request: &InferenceRequest,
    claim: &WorkClaim,
    expected_lease_token: Uuid,
    executor: &InferenceRequest,
    decision: Option<&DecisionProfileBinding>,
) -> Result<Uuid, InferenceError> {
    reserve_step(
        store,
        transaction,
        inference_id,
        request,
        claim,
        expected_lease_token,
        WorkStep::Dispatch,
        Some((executor, decision)),
    )
    .await
}

/// Freeze the planner's request against the exact native PLAN attempt.
pub(crate) async fn submit_planning_in(
    store: &InferenceStore,
    transaction: &mut Transaction<'_, Postgres>,
    inference_id: Uuid,
    request: &InferenceRequest,
    claim: &WorkClaim,
    expected_lease_token: Uuid,
) -> Result<Uuid, InferenceError> {
    reserve_step(
        store,
        transaction,
        inference_id,
        request,
        claim,
        expected_lease_token,
        WorkStep::Planning,
        None,
    )
    .await
}

pub(super) async fn submit_recovery_in(
    store: &InferenceStore,
    transaction: &mut Transaction<'_, Postgres>,
    inference_id: Uuid,
    request: &InferenceRequest,
    claim: &WorkClaim,
    expected_lease_token: Uuid,
) -> Result<Uuid, InferenceError> {
    reserve_step(
        store,
        transaction,
        inference_id,
        request,
        claim,
        expected_lease_token,
        WorkStep::PlanningRecovery,
        None,
    )
    .await
}

pub(crate) async fn submit_synthesis_in(
    store: &InferenceStore,
    transaction: &mut Transaction<'_, Postgres>,
    inference_id: Uuid,
    request: &InferenceRequest,
    claim: &WorkClaim,
    expected_lease_token: Uuid,
) -> Result<Uuid, InferenceError> {
    reserve_step(
        store,
        transaction,
        inference_id,
        request,
        claim,
        expected_lease_token,
        WorkStep::Synthesis,
        None,
    )
    .await
}

pub(crate) struct WorkCallScope {
    pub work_id: Uuid,
    pub work_attempt_id: Uuid,
    pub native_tools: Option<crate::app::mcp::native::Context>,
    pub agent_id: i32,
    pub lease_token: Uuid,
    pub output_validator: Option<crate::app::harness::inference::OutputValidator>,
}

/// Freeze a step while the caller owns the Work lease. The caller reuses the
/// same inference ID after an uncertain submission commit.
pub(crate) async fn submit_in(
    store: &InferenceStore,
    transaction: &mut Transaction<'_, Postgres>,
    inference_id: Uuid,
    request: &InferenceRequest,
    claim: &WorkClaim,
    expected_lease_token: Uuid,
) -> Result<Uuid, InferenceError> {
    if claim.driver != WorkDriver::Internal {
        return Err(InferenceError::Unavailable(
            "This Work uses its own agent harness.",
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
    claim: &WorkClaim,
    expected_lease_token: Uuid,
) -> Result<Uuid, InferenceError> {
    reserve_step(
        store,
        transaction,
        inference_id,
        request,
        claim,
        expected_lease_token,
        WorkStep::Execute,
        None,
    )
    .await
}

async fn reserve_step(
    store: &InferenceStore,
    transaction: &mut Transaction<'_, Postgres>,
    inference_id: Uuid,
    request: &InferenceRequest,
    claim: &WorkClaim,
    expected_lease_token: Uuid,
    step: WorkStep,
    dispatch: Option<(&InferenceRequest, Option<&DecisionProfileBinding>)>,
) -> Result<Uuid, InferenceError> {
    InferenceFacade::validate(request)?;
    let decision = dispatch.and_then(|(_, binding)| binding);
    if inference_id.is_nil()
        || expected_lease_token.is_nil()
        || !claim.permits_step(request, step)
        || (matches!(step, WorkStep::Planning | WorkStep::PlanningRecovery)
            && has_output_correction(request))
        || match (&request.output, decision) {
            (crate::app::harness::contracts::Output::Decision { .. }, Some(binding)) => {
                step != WorkStep::Dispatch
                    || !binding.is_work_dispatch()
                    || binding.primary_llm_id() != claim.model_id
            }
            (crate::app::harness::contracts::Output::Decision { .. }, None) | (_, Some(_)) => true,
            _ => false,
        }
    {
        return Err(InferenceError::Forbidden);
    }
    let active = authorize_step_in(transaction, claim, step, Some(request)).await?;
    if active.lease_token != expected_lease_token
        || active
            .phase_inference_id
            .is_some_and(|id| id != inference_id)
    {
        return Err(InferenceError::Forbidden);
    }
    let proof = WorkInferenceProof {
        inference_id,
        lease_token: active.lease_token,
        claim: claim.clone(),
        step,
    };
    let profile_fallback = if claim.driver == WorkDriver::Internal
        && decision.is_none() && active.requester_user_id.is_some()
    {
        crate::app::llm::profile_selection::resolve_work_fallback_in(
            transaction,
            claim.agent_id,
            claim.model_id,
            &request.purpose,
            claim.executor_profile_effort.as_deref(),
        )
        .await
        .map_err(|_| InferenceError::Storage)?
    } else {
        None
    };
    let authority = InferenceAuthority {
        profile_fallback,
        requester_user_id: active.requester_user_id,
        source_kind: Some(SOURCE_KIND.into()),
        source_id: Some(claim.work_id.to_string()),
        origin_claim: Some(serde_json::to_value(proof).map_err(|_| InferenceError::Storage)?),
        manual_driver: claim.driver == WorkDriver::ClaudeEmbedded,
        ..InferenceAuthority::default()
    };
    let mut frozen = serde_json::to_value(request).map_err(|_| InferenceError::Storage)?;
    frozen["agent_id"] = json!(claim.agent_id);
    if let Some((executor, _)) = dispatch {
        let mut context = json!(executor);
        if executor.prompt == request.prompt {
            context.as_object_mut().ok_or(InferenceError::Storage)?.remove("prompt");
        }
        frozen["work_executor"] = context;
    }
    if let Some(binding) = decision {
        frozen["decision_profile_binding"] =
            serde_json::to_value(binding).map_err(|_| InferenceError::Storage)?;
    }
    match step {
        WorkStep::Execute if claim.driver == WorkDriver::Internal && !active.text_only => {
            // A re-admitted Work keeps the allowance of its logical run.
            // A fresh run, including an explicit retry, uses current settings.
            let previous:Option<Value>=sqlx::query_scalar(
                "SELECT i.request->'native_tool_limit' FROM public.work_attempts p
                 JOIN public.llm_inferences i ON p.data#>'{native_text,inference_id}'=to_jsonb(i.id)
                 WHERE p.work_id=$1 AND p.data#>'{agent_run,request_run_id}'=to_jsonb($2::uuid)
                   AND i.request->'run_id'=to_jsonb($2::uuid) AND i.request ? 'native_tool_limit'
                   AND i.authority->>'source_kind'='work' AND i.authority->'source_id'=to_jsonb($1::uuid)
                   AND i.authority#>'{origin_claim,claim,attempt_id}'=to_jsonb(p.id)
                 ORDER BY p.attempt_number LIMIT 1",
            ).bind(claim.work_id).bind(claim.run_id).fetch_optional(&mut **transaction).await.map_err(|_|InferenceError::Storage)?;
            frozen["native_tool_limit"] = match previous {
                Some(limit) => limit,
                None => json!(
                    crate::app::llm::embedded_limit::tool_call_limit(transaction)
                        .await
                        .map_err(|_| InferenceError::Storage)?
                ),
            };
        }
        WorkStep::Execute => {}
        WorkStep::Dispatch | WorkStep::Synthesis => {
            frozen["api_request"] =
                json!({"request_limit": active.request_limit, "output_retries": 0});
        }
        WorkStep::Planning => {
            frozen["api_request"] = planning_retry_limits();
        }
        WorkStep::PlanningRecovery => frozen["api_request"] = recovery_retry_limits(),
    }
    // A queued or settled SDK turn admitted by an older server already
    // has an inline reservation. Verify its exact identity without migrating
    // the row or reserving a second generation.
    if authority.manual_driver
        && let Some(matches) = sqlx::query_scalar::<_, bool>(
            "SELECT request=$2::jsonb||jsonb_build_object('schema_version',$3::text)
                 AND authority=$4 AND requester_user_id IS NOT DISTINCT FROM $5
                 AND replay_of_id IS NULL
             FROM public.llm_inferences WHERE id=$1 AND NOT request ? 'run_file' FOR SHARE",
        )
        .bind(inference_id)
        .bind(&frozen)
        .bind(crate::app::llm::store::REQUEST_VERSION)
        .bind(json!(authority))
        .bind(authority.requester_user_id)
        .fetch_optional(&mut **transaction)
        .await
        .map_err(|_| InferenceError::Storage)?
    {
        return matches.then_some(inference_id).ok_or(InferenceError::Forbidden);
    }
    if authority.manual_driver && active.requester_user_id.is_some()
        && let Some(backup) = crate::app::llm::profile_selection::resolve_work_fallback_in(
            transaction, claim.agent_id, claim.model_id, &request.purpose,
            claim.executor_profile_effort.as_deref(),
        ).await.map_err(|_| InferenceError::Storage)?
    {
        frozen["gateway_fallback"] = json!(backup);
    }
    let dispatch = profile_dispatch(transaction, claim, step, &mut frozen).await?;
    // The creation notice may have been consumed before capacity became
    // available. Wake the owner only if this reservation actually commits.
    crate::core::websocket::notify(transaction, "work.wake", None, Value::Null)
        .await.map_err(|_| InferenceError::Storage)?;
    let (profile, command) = Profile::bind(store, transaction, inference_id, &frozen, &authority, None, dispatch)
        .map_err(store_error)?;
    execution::submit(profile, command)
        .await
        .map(|_| inference_id)
        .map_err(|error| store_error(error.store_error()))
}

/// Read the routing witness under the Work and attempt locks taken by
/// authorize_step_in. The model slot may be standard even for high effort.
async fn profile_dispatch(
    tx: &mut Transaction<'_, Postgres>,
    claim: &WorkClaim,
    step: WorkStep,
    frozen: &mut Value,
) -> Result<Value, InferenceError> {
    let (effort, route, inferred, choices): (String, Option<String>, bool, Option<Value>) =
        sqlx::query_as(
            "SELECT w.effort,w.dispatch_result#>>'{decision,route}',
                    w.dispatch_result#>>'{decision_inference,inference_id}' IS NOT NULL,
                    a.data#>'{native_text,dispatch,choices}'
             FROM public.work w JOIN public.work_attempts a ON a.work_id=w.id
             WHERE w.id=$1 AND a.id=$2",
        )
        .bind(claim.work_id)
        .bind(claim.attempt_id)
        .fetch_one(&mut **tx)
        .await
        .map_err(|_| InferenceError::Storage)?;
    if step == WorkStep::Dispatch {
        let choices: Vec<DispatchChoice> =
            serde_json::from_value(choices.ok_or(InferenceError::Forbidden)?)
                .map_err(|_| InferenceError::Forbidden)?;
        if choices.is_empty() || choices.len() > 3 || choices.iter().any(|c| c.work_code().is_none()) {
            return Err(InferenceError::Forbidden);
        }
        frozen["work_dispatch_choices"] = json!(choices);
        return Ok(Value::Null);
    }
    let assigned = if step.is_execute() { "EXEC" } else { "PLAN" };
    if route.as_deref().is_some_and(|route| route != assigned) {
        return Err(InferenceError::Forbidden);
    }
    let policy = DriverPolicy::for_driver(Some(claim.driver.code()))
        .map_err(|_| InferenceError::Forbidden)?;
    let selection = work_dispatch(policy, WorkConstraints {
        forced_route: Some(assigned),
        forced_effort: Some(&effort),
        ..Default::default()
    }).map_err(|_| InferenceError::Forbidden)?;
    let DispatchSelection::Deterministic { decision, .. } = selection else {
        return Err(InferenceError::Forbidden);
    };
    decision.choice.work_projection(inferred).ok_or(InferenceError::Forbidden)
}

/// Server-only proof for opening a requester's connection. Never accept a
/// user id from a model or a tool as evidence that the Work can use it.
#[derive(Clone, PartialEq, Eq)]
pub(crate) struct WorkModelSource {
    inference: Uuid,
    requester: i32,
    origin: Value,
    work: Uuid,
    attempt: Uuid,
    run: Uuid,
    agent: i32,
    purpose: String,
}

impl WorkModelSource {
    pub(crate) fn requester(&self) -> i32 {
        self.requester
    }

    pub(crate) fn matches_journal(
        &self,
        inference: Uuid,
        authority: &InferenceAuthority,
        call: &CallAdmission<'_>,
    ) -> bool {
        self.inference == inference
            && call.work_id == Some(self.work)
            && call.work_attempt_id == Some(self.attempt)
            && call.conversation_round_id.is_none()
            && call.run_id == self.run
            && call.agent_id == Some(self.agent)
            && call.purpose == self.purpose
            && authority.requester_user_id == Some(self.requester)
            && authority.origin_claim.as_ref() == Some(&self.origin)
            && authority.source_kind.as_deref() == Some(SOURCE_KIND)
            && authority.source_id.as_deref() == Some(self.work.to_string().as_str())
            && !authority.authenticated_direct
            && !authority.manual_driver
            && !authority.messenger_origin
            && authority.scheduled_worker.is_none()
    }
}

/// Check the durable Work and its ancestry before the credential can be
/// opened. The physical call also runs authorize_call under the live lease.
pub(crate) async fn model_source(
    pool: &PgPool,
    inference: Uuid,
    request: &InferenceRequest,
    authority: &InferenceAuthority,
) -> Result<WorkModelSource, InferenceError> {
    let mut tx = pool.begin().await.map_err(|_| InferenceError::Storage)?;
    let source = model_source_in(&mut tx, inference, request, authority).await?;
    tx.commit().await.map_err(|_| InferenceError::Storage)?;
    Ok(source)
}

async fn model_source_in(
    tx: &mut Transaction<'_, Postgres>,
    inference: Uuid,
    request: &InferenceRequest,
    authority: &InferenceAuthority,
) -> Result<WorkModelSource, InferenceError> {
    let proof = bound_proof(inference, request, authority)?;
    if authority.authenticated_direct
        || authority.manual_driver
        || authority.messenger_origin
        || authority.scheduled_worker.is_some()
    {
        return Err(InferenceError::Forbidden);
    }
    let active = active_proof(tx, &proof, authority, None).await?;
    let requester = active.requester_user_id.ok_or(InferenceError::Forbidden)?;
    check_model_lineage(tx, proof.claim.work_id, requester).await?;
    Ok(WorkModelSource {
        inference,
        requester,
        origin: authority.origin_claim.clone().ok_or(InferenceError::Forbidden)?,
        work: proof.claim.work_id,
        attempt: proof.claim.attempt_id,
        run: proof.claim.run_id,
        agent: proof.claim.agent_id,
        purpose: request.purpose.clone(),
    })
}

pub(crate) async fn check_model_lineage(
    tx: &mut Transaction<'_, Postgres>,
    work: Uuid,
    requester: i32,
) -> Result<(), InferenceError> {
    let authorized: bool = sqlx::query_scalar(
        "WITH RECURSIVE lineage(id,parent,source,requester,platform) AS (
            SELECT id,parent_id,source_work_id,requester_user_id,message_platform
            FROM public.work WHERE id=$1
            UNION
            SELECT w.id,w.parent_id,w.source_work_id,w.requester_user_id,w.message_platform
            FROM lineage l JOIN public.work w ON w.id IN (l.parent,l.source)
         ) SELECT EXISTS (SELECT FROM lineage WHERE parent IS NULL AND source IS NULL)
            AND NOT EXISTS (SELECT FROM lineage l WHERE l.requester IS DISTINCT FROM $2
                OR l.platform <> 'internal'
                OR EXISTS (SELECT FROM public.mail_inbound_receipts m WHERE m.work_id=l.id))",
    )
    .bind(work)
    .bind(requester)
    .fetch_one(&mut **tx)
    .await
    .map_err(|_| InferenceError::Storage)?;
    if !authorized {
        return Err(InferenceError::Forbidden);
    }
    Ok(())
}

/// Run inside the physical admission transaction, before recording the provider
/// call. The shared run allowance counts calls across Work attempts.
pub(crate) async fn authorize_call(
    transaction: &mut Transaction<'_, Postgres>,
    inference_id: Uuid,
    request: &InferenceRequest,
    authority: &InferenceAuthority,
) -> Result<WorkCallScope, InferenceError> {
    authorize_bound_call(transaction, inference_id, request, authority, true).await
}

/// A provider switch completes the logical request that already acquired
/// the allowance. The journal must also verify the failed predecessor.
pub(crate) async fn authorize_profile_follow_up(
    transaction: &mut Transaction<'_, Postgres>,
    inference_id: Uuid,
    request: &InferenceRequest,
    authority: &InferenceAuthority,
) -> Result<WorkCallScope, InferenceError> {
    if authority.profile_fallback.is_none() {
        return Err(InferenceError::Forbidden);
    }
    authorize_bound_call(transaction, inference_id, request, authority, false).await
}

async fn authorize_bound_call(
    transaction: &mut Transaction<'_, Postgres>,
    inference_id: Uuid,
    request: &InferenceRequest,
    authority: &InferenceAuthority,
    new_request: bool,
) -> Result<WorkCallScope, InferenceError> {
    let proof = bound_proof(inference_id, request, authority)?;
    if authority.manual_driver {
        return Err(InferenceError::Forbidden);
    }
    let active = active_proof(transaction, &proof, authority, Some(request)).await?;
    if new_request {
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
    }
    Ok(WorkCallScope {
        work_id: proof.claim.work_id,
        work_attempt_id: proof.claim.attempt_id,
        native_tools: (!active.text_only
            && proof.claim.driver == WorkDriver::Internal
            && proof.step.is_execute()
            && matches!(request.output, crate::app::harness::contracts::Output::Text)
            && request.purpose == "agent.exec")
            .then(|| crate::app::mcp::native::Context::Work {
                claim: proof.claim.clone(),
                lease_token: proof.lease_token,
            }),
        agent_id: proof.claim.agent_id,
        lease_token: proof.lease_token,
        output_validator: active
            .planning_limits
            .map(super::native_plan::planner_output_validation::validator),
    })
}

/// Check the owner again while the call is streaming. The Work worker alone
/// renews its lease. This recheck does not claim another model request.
pub(crate) async fn check_in_flight(
    pool: &PgPool,
    inference_id: Uuid,
    request: &InferenceRequest,
    authority: &InferenceAuthority,
) -> Result<(), InferenceError> {
    let mut transaction = pool.begin().await.map_err(|_| InferenceError::Storage)?;
    let proof = bound_proof(inference_id, request, authority)?;
    if proof.claim.driver == WorkDriver::ClaudeEmbedded {
        // A callback can hold the agent's approval lock and still need to
        // write its attempt. Wait at the Work boundary before taking either
        // of those locks, in the same order used to settle the turn.
        lock_work_parent_in(&mut transaction, proof.claim.work_id).await?;
        lock_work(&mut transaction, proof.claim.work_id).await?;
    }
    active_proof(&mut transaction, &proof, authority, None).await?;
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
    active_proof(transaction, &proof, authority, None).await?;
    Ok(())
}

/// Read the canonical result and acknowledge it on the active Work attempt.
/// The Work workflow still owns tool dispatch, completion, and accumulated cost.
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
    lock_work_parent_in(transaction, proof.claim.work_id).await?;
    lock_work(transaction, proof.claim.work_id).await?;
    let active = active_proof(transaction, &proof, &authority, None).await?;

    // Keep only the receipt on Work. AIResult and its messages remain in the
    // inference journal and are available even if a stale Work lease rejects it.
    let receipt = json!({"run_id": proof.claim.run_id, "status": state});
    // Both rows are already pinned. First publication and immutable replay
    // share one statement, without touching runtime activity on replay.
    let (existing, recorded) = sqlx::query_as::<_, (Option<Value>, bool)>(
        "WITH prior AS MATERIALIZED (
           SELECT id,data #> ARRAY[$2::text,$3::text] AS receipt
           FROM public.work_attempts WHERE id=$1
         ), recorded AS (
           UPDATE public.work_attempts a SET data = jsonb_set(
            CASE WHEN data#>>'{call_recovery,state}'='requested' AND data#>'{call_recovery,run_id}'=to_jsonb($5::uuid)
                 THEN jsonb_set(data,'{call_recovery,state}',to_jsonb('refused'::text)) ELSE data END,
            ARRAY[$2::text], COALESCE(data->$2, '{}'::jsonb) || jsonb_build_object($3::text,$4::jsonb)
         ) || jsonb_build_object('runtime_activity', jsonb_build_object('run_id',$5::uuid,'at',clock_timestamp()))
           FROM prior WHERE a.id=prior.id AND prior.receipt IS NULL AND a.lease_token=$6
             AND $7::timestamptz > clock_timestamp()
             AND (data->$2 IS NULL OR jsonb_typeof(data->$2)='object')
           RETURNING a.id
         )
         SELECT prior.receipt, EXISTS(SELECT FROM recorded) FROM prior",
    )
    .bind(proof.claim.attempt_id)
    .bind(RECEIPT_KEY)
    .bind(inference_id.to_string())
    .bind(&receipt)
    .bind(proof.claim.run_id)
    .bind(proof.lease_token)
    .bind(active.lease_until)
    .fetch_one(&mut **transaction)
    .await
    .map_err(|_| InferenceError::Storage)?;
    if let Some(existing) = existing {
        if existing != receipt {
            return Err(InferenceError::Protocol("A Work inference receipt is immutable."));
        }
    } else if !recorded {
        return Err(InferenceError::Forbidden);
    }
    Ok(Some(result))
}

fn bound_proof(
    inference_id: Uuid,
    request: &InferenceRequest,
    authority: &InferenceAuthority,
) -> Result<WorkInferenceProof, InferenceError> {
    let proof: WorkInferenceProof = serde_json::from_value(
        authority
            .origin_claim
            .clone()
            .ok_or(InferenceError::Forbidden)?,
    )
    .map_err(|_| InferenceError::Forbidden)?;
    if authority.source_kind.as_deref() != Some(SOURCE_KIND)
        || authority.source_id.as_deref() != Some(proof.claim.work_id.to_string().as_str())
        || proof.inference_id != inference_id
        || proof.lease_token.is_nil()
        || authority.manual_driver != (proof.claim.driver == WorkDriver::ClaudeEmbedded)
        || (matches!(
            proof.step,
            WorkStep::Planning | WorkStep::PlanningRecovery | WorkStep::Synthesis
        ) && (authority.requester_user_id.is_none()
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
fn recovery_retry_limits() -> Value {
    json!({"request_limit":2,"output_retries":1})
}

/// Identify the only source-owned Work operation eligible for structured
/// output correction. The frozen request has no correction history. A later
/// physical call uses a journal ticket while Work revalidates the live lease.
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
        ((proof.step == WorkStep::Planning && frozen["api_request"] == planning_retry_limits())
            || (proof.step == WorkStep::PlanningRecovery
                && frozen["api_request"] == recovery_retry_limits()))
            && frozen["agent_id"] == json!(proof.claim.agent_id)
            && !has_output_correction(&request)
    })
}

async fn active_proof(
    transaction: &mut Transaction<'_, Postgres>,
    proof: &WorkInferenceProof,
    authority: &InferenceAuthority,
    new_call: Option<&InferenceRequest>,
) -> Result<WorkAuthority, InferenceError> {
    let active = authorize_step_in(transaction, &proof.claim, proof.step, new_call).await?;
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

async fn lock_work(
    transaction: &mut Transaction<'_, Postgres>,
    work_id: Uuid,
) -> Result<(), InferenceError> {
    sqlx::query_scalar::<_, Uuid>("SELECT id FROM public.work WHERE id=$1 FOR NO KEY UPDATE")
        .bind(work_id)
        .fetch_optional(&mut **transaction)
        .await
        .map_err(|_| InferenceError::Storage)?
        .map(|_| ())
        .ok_or(InferenceError::Forbidden)
}

pub(super) fn store_error(error: StoreError) -> InferenceError {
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
pub(crate) use tests::exercise_attachment;

#[cfg(test)]
mod planning_tests {
    use super::*;
    use crate::app::harness::contracts::ModelParameters;

    #[test]
    fn correction_eligibility_requires_the_exact_frozen_planning_operation() {
        let claim = WorkClaim {
            work_id: Uuid::new_v4(),
            attempt_id: Uuid::new_v4(),
            run_id: Uuid::new_v4(),
            agent_id: 1,
            model_id: 2,
            model_code: "synthetic-planner".into(),
            reasoning_effort: None,
            executor_profile_effort: Some("high".into()),
            request_limit: Some(PLANNING_REQUEST_LIMIT),
            driver: WorkDriver::Internal,
        };
        let request = InferenceRequest {
            run_id: claim.run_id,
            origin: claim.origin(),
            llm_id: claim.model_id,
            prompt: "Plan the synthetic work.".into(),
            system_prompt: String::new(),
            history: Vec::new(),
            parameters: ModelParameters {
                temperature: Some(0.0),
                ..Default::default()
            },
            output: crate::app::work::native_plan::planning_output(),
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
            source_id: Some(claim.work_id.to_string()),
            origin_claim: Some(json!(WorkInferenceProof {
                inference_id,
                lease_token: Uuid::new_v4(),
                claim,
                step: WorkStep::Planning,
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

/// Only the text executor can recover its physical generation. Never hand a
/// cancellation ticket to planning, an external driver or a tool checkpoint.
pub(crate) fn is_recoverable_operation(
    inference: Uuid,
    frozen: &Value,
    authority: &InferenceAuthority,
) -> bool {
    let Ok(request) = InferenceRequest::deserialize(frozen) else {
        return false;
    };
    matches!(request.output, crate::app::harness::contracts::Output::Text)
        && bound_proof(inference, &request, authority).is_ok_and(|proof| {
            proof.step.is_execute() && proof.claim.driver == WorkDriver::Internal
        })
}

/// The caller is the inference lease owner. Consume one command under the
/// same Work ownership check used for every streaming heartbeat.
pub(crate) async fn check_generation(
    pool: &PgPool,
    inference: Uuid,
    request: &InferenceRequest,
    authority: &InferenceAuthority,
    call: Uuid,
) -> Result<bool, InferenceError> {
    let proof = bound_proof(inference, request, authority)?;
    let mut tx = pool.begin().await.map_err(|_| InferenceError::Storage)?;
    // The attempt is locked by active_proof. A request committed after this
    // heartbeat wakes the next one, so quiet streams need no UPDATE.
    let active = active_proof(&mut tx, &proof, authority, None).await?;
    if !active.recovery_requested
        || proof.claim.driver != WorkDriver::Internal
        || !proof.step.is_execute()
        || !matches!(request.output, crate::app::harness::contracts::Output::Text)
    {
        tx.commit().await.map_err(|_| InferenceError::Storage)?;
        return Ok(false);
    }
    let accepted=sqlx::query(
        "UPDATE public.work_attempts a SET data=jsonb_set(data,'{call_recovery,state}',to_jsonb('accepted'::text))
         WHERE a.id=$1 AND a.lease_token=$2 AND a.worker_id=$3 AND a.finished_at IS NULL
           AND a.data#>'{call_recovery,run_id}'=to_jsonb($4::uuid)
           AND a.data#>>'{call_recovery,state}'='requested'
           AND a.data->'native_recovery_call'=to_jsonb($5::uuid)
           AND a.data#>'{agent_run,call_recovery}'='true'::jsonb
           AND a.data#>'{agent_run,local_interrupt}'='true'::jsonb
           AND (NOT (a.data ? 'native_tools') OR jsonb_typeof(a.data#>'{native_tools,recovery}')='string')
  AND NOT (a.data ? 'agent_checkpoint' OR a.data ? 'native_wait')
           AND EXISTS(SELECT FROM public.llm_calls c WHERE c.id=$5 AND c.status='running'
                      AND c.work_attempt_id=a.id AND c.agent_run_id=$4 AND c.purpose='agent.exec')"
    ).bind(proof.claim.attempt_id).bind(proof.lease_token).bind(super::native_text::WORKER)
      .bind(request.run_id).bind(call).execute(&mut *tx).await.map_err(|_|InferenceError::Storage)?;
    tx.commit().await.map_err(|_| InferenceError::Storage)?;
    Ok(accepted.rows_affected() == 1)
}
