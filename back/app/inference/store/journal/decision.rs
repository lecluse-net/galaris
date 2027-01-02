use crate::app::inference::work_calls::WorkCalls;
use crate::{app::inference::turns::TurnDriver,modules::Turns};
use serde_json::{Value, json};
use sqlx::{PgConnection, Postgres, Transaction};
use uuid::Uuid;

use crate::app::{
    inference::contracts::{InferenceError, InferenceOrigin, InferenceRequest, Output},
    inference::{
        decision_execution::{owns_lab_decision, text_request},
        model_admission::{
            AdmissionError, WorkSource,
            decision::{DecisionPermit, DecisionProfileBinding, lock_decision_admission, message_source},
        },
    },
};

use super::super::load_operation;
use super::{
    AIResult, CallAccounting, CallAdmission, InferenceAuthority, InferenceState, InferenceStore,
    Lease, Operation, StoreError, allows_next_call, database_now, finish_call_in,
    finish_owned_attempt, insert_physical_call, lock_open_call, validate_admission, verify_lease,
};

#[cfg(test)]
#[path = "../../tests/store/journal/decision/mod.rs"]
mod tests;

const PURPOSE: &str = "profile.decision";
const WORK_PURPOSE: &str = "agent.dispatch";
const UNAVAILABLE: &str = "decision_provider_unavailable";

/// A provider-side failure after attempting a model, with no valid decision.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum DecisionUnavailableReason {
    Transport,
    Http(u16),
    InvalidResponse,
}

impl DecisionUnavailableReason {
    pub(crate) fn summary(self) -> Option<String> {
        let detail = match self {
            Self::Transport => "Decision provider failed during transport.",
            Self::Http(status @ (300..=400 | 404..=599)) => {
                return Some(format!("Decision provider returned HTTP {status}."));
            }
            Self::Http(_) => return None,
            Self::InvalidResponse => "Decision provider returned an invalid response.",
        };
        Some(detail.to_owned())
    }
}

#[derive(Clone, Copy)]
pub(crate) struct DecisionTrace<'a> {
    pub effective_model: &'a str,
    pub upstream_request_id: Option<&'a str>,
}

impl InferenceStore {
    /// Admit the exact specialized primary or its one authorized text successor.
    pub(crate) async fn start_decision_call_in(
        &self,
        transaction: &mut Transaction<'_, Postgres>,
        encryption: Option<&crate::core::crypto::Encryption>,
        lease: &Lease,
        binding: &DecisionProfileBinding,
        permit: &DecisionPermit,
        admission: &CallAdmission<'_>,
        predecessor: Option<Uuid>,
    ) -> Result<Uuid, StoreError> {
        if binding.goal_agent_id().is_none() {
            permit.lock_signed_registry(transaction).await?;
        }
        // Work must be locked before the inference; Work itself reads its
        // inference only after locking the original phase/attempt.
        let preview = load_operation(transaction, lease.inference_id).await?;
        let (original_authority, preview_binding, original_scope) = decision_scope(&preview)?;
        if preview.request.get("run_file").is_some() && preview_binding.is_direct_profile() {
            let owner = original_authority.requester_user_id.ok_or(StoreError::LostLease)?;
            crate::app::inference::direct::recheck_grant(transaction, owner, &preview.request)
                .await.map_err(|error| StoreError::Admission(AdmissionError::Inference(error)))?;
        }
        if preview_binding.lab_run().is_some() {
            authorize_lab(transaction, lease.inference_id, &original_scope.request, &original_authority)
                .await?;
        } else if preview_binding.process_reply_agent().is_some() {
            Box::pin(Turns::authorize_reply_decision(
                transaction, lease.inference_id, &original_authority, &preview.request, encryption,
            )).await.map_err(|error| StoreError::Admission(AdmissionError::Inference(error)))?;
        } else if preview_binding.process_agent().is_some() {
            crate::app::inference::process::authorize(
                transaction,
                lease.inference_id,
                &original_scope.request,
                &original_authority,
            )
            .await?;
        } else if preview_binding.dream_agent().is_some() {
            (message_source().lock_input)(
                transaction,
                lease.inference_id,
                &original_scope.request,
                &original_authority,
                &preview_binding,
            )
            .await
            .map_err(|error| StoreError::Admission(AdmissionError::Inference(error)))?;
        } else if let Some(agent) = preview_binding.contact_agent() {
            crate::app::inference::contact::authorize(
                transaction,
                lease.inference_id,
                &original_scope.request,
                &original_authority,
                Some(agent),
            )
            .await?;
        } else if let Some((agent,role,room,external)) = preview_binding.question_scope() {
            let user=original_authority.requester_user_id.ok_or(StoreError::Conflict("Missing requester"))?;
            crate::app::inference::decision_router::authorize_question(transaction,agent,user,role,room,external)
                .await.map_err(|error| StoreError::Admission(AdmissionError::Inference(error)))?;
        } else if let Some((agent, role)) = preview_binding.memory_scope() {
            crate::app::inference::source_requests::DUPLICATE.emit((
                transaction,
                &original_scope.request,
                &original_authority,
                agent,
                role,
            )).await.expect("duplicate check bound at startup")
            .map_err(|error| StoreError::Admission(AdmissionError::Inference(error)))?;
        } else if preview_binding.goal_agent_id().is_some() {
            let active = crate::app::inference::source_requests::TRACKING.emit((
                transaction,
                lease.inference_id,
                &original_scope.request,
                &original_authority,
            )).await.expect("tracking bound at startup")
            .map_err(|error| StoreError::Admission(AdmissionError::Inference(error)))?;
            if original_scope.work_id != Some(active.work_id)
                || original_scope.work_attempt_id != Some(active.attempt_id)
                || original_scope.agent_id != Some(active.agent_id)
            {
                return Err(StoreError::Admission(AdmissionError::Inference(
                    InferenceError::Forbidden,
                )));
            }
            permit.lock_signed_registry(transaction).await?;
        } else if original_scope.work_id.is_some() {
            let active = Turns::authorize_call(
                transaction,
                lease.inference_id,
                &original_scope.request,
                &original_authority,
            )
            .await
            .map_err(|error| StoreError::Admission(AdmissionError::Inference(error)))?;
            if original_scope.work_id != Some(active.work_id)
                || original_scope.work_attempt_id != Some(active.work_attempt_id)
                || original_scope.agent_id != Some(active.agent_id)
            {
                return Err(StoreError::Admission(AdmissionError::Inference(
                    InferenceError::Forbidden,
                )));
            }
        }
        let (operation, _) = verify_lease(transaction, lease).await?;
        let (authority, frozen, scope) = decision_scope(&operation)?;
        let following = predecessor.is_some();
        if operation.request != preview.request
            || authority != original_authority
            || binding != &frozen
            || admission.llm_id != permit.llm_id()
            || admission.provider_id != permit.provider_id()
            || admission.model != permit.model_name()
            || (permit.is_text_fallback() || permit.is_decision_alternate()) != following
            || (permit.is_text_fallback()
                && binding.text_fallback_llm_id() != Some(admission.llm_id))
            || (permit.is_decision_alternate()
                && binding.decision_alternate().map(|m| m.1) != Some(admission.llm_id))
            || (!following && admission.llm_id != binding.primary_llm_id())
            || (!permit.is_text_fallback()
                && admission.provider_code != Some(permit.decision_code()))
            || admission.run_id != scope.request.run_id
            || admission.purpose != scope.request.purpose
            || admission.codex.is_some()
            || permit.work_credential().is_some_and(|credential| {
                !binding.is_work_dispatch()
                    || !permit.is_text_fallback()
                    || authority.work_gateway.is_some()
                    || !matches!(credential.work_source(), Some(WorkSource::Execution(source))
                        if source.matches_journal(operation.id, &authority, admission))
            })
            || admission.agent_id != scope.agent_id
            || admission.work_id != scope.work_id
            || admission.work_attempt_id != scope.work_attempt_id
            || admission.conversation_round_id != binding.process_reply_agent().map(|_| scope.request.run_id)
            || admission.deep_session_id.is_some()
            || admission.deep_submission_id.is_some()
        {
            return Err(StoreError::Conflict(
                "The call differs from the frozen decision binding",
            ));
        }
        validate_admission(admission)?;
        if operation.status != InferenceState::Running
            || operation.deadline_expired(database_now(transaction).await?)
            || !allows_next_call(&operation.request, if following { 1 } else { 0 })
        {
            return Err(StoreError::Conflict("The decision no longer admits calls"));
        }
        let recipient = authority.requester_user_id.ok_or(StoreError::Conflict(
            "The decision has no authenticated requester",
        ))?;
        let reason = match predecessor {
            Some(id) => Some(
                eligible_predecessor(transaction, lease, binding, &scope, recipient, id).await?,
            ),
            None => {
                let exists: bool = sqlx::query_scalar(
                    "SELECT EXISTS(SELECT 1 FROM llm_calls WHERE inference_attempt_id=$1 OR
                        ($2::uuid IS NOT NULL AND work_id=$2 AND work_attempt_id=$3 AND agent_run_id=$4 AND purpose=$5))",
                )
                .bind(lease.attempt_id)
                .bind(scope.work_id)
                .bind(scope.work_attempt_id)
                .bind(scope.request.run_id)
                .bind(&scope.request.purpose)
                .fetch_one(&mut **transaction)
                .await?;
                if exists {
                    return Err(StoreError::Conflict(
                        "The decision already has a physical call",
                    ));
                }
                None
            }
        };
        let started_at =
            lock_decision_admission(transaction, binding, permit, recipient, admission.priority)
                .await
                .map_err(StoreError::Admission)?;
        verify_lease(transaction, lease).await?;
        if binding.lab_run().is_some() {
            // Budget and model locks may have outlasted the Lab lease.
            authorize_lab(transaction, lease.inference_id, &scope.request, &authority).await?;
        }
        if operation.deadline_expired(database_now(transaction).await?) {
            return Err(StoreError::Conflict("The decision no longer admits calls"));
        }
        let request = decision_request_trace(&operation, binding, predecessor)?;
        let id = insert_physical_call(
            transaction,
            super::CallOwner::Worker(lease),
            &authority,
            &request,
            admission,
            started_at,
            permit.is_text_fallback(),
        )
        .await?;
        if let Some(reason) = reason {
            sqlx::query(
                "UPDATE llm_calls SET fallback_profile_id=$2,fallback_from_llm_id=$3,fallback_reason=$4
                 WHERE id=$1",
            )
            .bind(id)
            .bind(binding.decision_alternate().map(|m|m.0).or(binding.profile_id))
            .bind(binding.primary_llm_id())
            .bind(reason)
            .execute(&mut **transaction)
            .await?;
        }
        Ok(id)
    }

    /// Close the failed primary and release its permit before checking the
    /// alternate's current provider, capacity and monetary budget.
    pub(crate) async fn settle_decision_unavailable(
        &self,
        lease: &Lease,
        call_id: Uuid,
        result: &AIResult,
        mut accounting: CallAccounting,
        reason: DecisionUnavailableReason,
        trace: Option<DecisionTrace<'_>>,
    ) -> Result<bool, StoreError> {
        let Some(audit_reason) = reason.summary() else {
            return Ok(false);
        };
        if result.success
            || result.structured_output.is_some()
            || !result.result.is_empty()
            || !result.messages.is_empty()
        {
            return Ok(false);
        }
        let mut transaction = self.pool.begin().await?;
        let (operation, _) = verify_lease(&mut transaction, lease).await?;
        let (_, binding, scope) = decision_scope(&operation)?;
        if operation.status != InferenceState::Running
            || operation.deadline_expired(database_now(&mut transaction).await?)
            || !binding.has_alternate()
            || !allows_next_call(&operation.request, 1)
            || lock_open_call(&mut transaction, Some(lease.attempt_id), call_id).await? != 1
            || !matches!(
                decision_leg(
                    &mut transaction,
                    lease,
                    &operation,
                    &binding,
                    &scope,
                    call_id
                )
                .await?,
                DecisionLeg::Native
            )
        {
            return Ok(false);
        }
        if let Some(trace) = trace {
            if reason != DecisionUnavailableReason::InvalidResponse {
                return Err(StoreError::InvalidRequest(
                    "Invalid provider decision trace",
                ));
            }
            persist_decision_trace(&mut transaction, call_id, trace).await?;
        }
        let mut rejected = result.clone();
        rejected.metadata.clear();
        rejected
            .metadata
            .insert("error".into(), json!(audit_reason));
        rejected
            .metadata
            .insert("decision_fallback_reason".into(), json!(audit_reason));
        accounting.finish_reason = Some(UNAVAILABLE.into());
        finish_call_in(
            &mut transaction,
            Some(lease),
            call_id,
            &rejected,
            accounting,
            false,
        )
        .await?;
        transaction.commit().await?;
        Ok(true)
    }

    pub(crate) async fn settle_decision_call(
        &self,
        lease: &Lease,
        call_id: Uuid,
        result: &AIResult,
        accounting: CallAccounting,
        trace: Option<DecisionTrace<'_>>,
        interrupted: bool,
    ) -> Result<InferenceState, StoreError> {
        let mut transaction = self.pool.begin().await?;
        let (operation, attempt) = verify_lease(&mut transaction, lease).await?;
        let (_, binding, scope) = decision_scope(&operation)?;
        lock_open_call(&mut transaction, Some(lease.attempt_id), call_id).await?;
        let leg = decision_leg(
            &mut transaction,
            lease,
            &operation,
            &binding,
            &scope,
            call_id,
        )
        .await?;
        if let Some(trace) = trace {
            if !matches!(leg, DecisionLeg::Native | DecisionLeg::Backup) {
                return Err(StoreError::InvalidRequest(
                    "Invalid provider decision trace",
                ));
            }
            persist_decision_trace(&mut transaction, call_id, trace).await?;
        }
        let cancelled = interrupted
            || matches!(
                operation.status,
                InferenceState::Stopping | InferenceState::Pausing
            );
        let result = super::finish_owned_call(
            &mut transaction,
            lease,
            call_id,
            result,
            accounting,
            cancelled,
        )
        .await?;
        let status =
            finish_owned_attempt(&mut transaction, &operation, &attempt, &result, interrupted)
                .await?;
        transaction.commit().await?;
        Ok(status)
    }
}

struct DecisionScope {
    request: InferenceRequest,
    work_id: Option<Uuid>,
    work_attempt_id: Option<Uuid>,
    agent_id: Option<i32>,
}

async fn authorize_lab(
    db: &mut PgConnection,
    inference: Uuid,
    request: &InferenceRequest,
    authority: &InferenceAuthority,
) -> Result<(), StoreError> {
    if !crate::app::inference::source_requests::authorize_lab(db, inference, request, authority)
        .await?
    {
        return Err(StoreError::Admission(AdmissionError::Inference(
            InferenceError::Forbidden,
        )));
    }
    Ok(())
}

fn decision_scope(
    operation: &Operation,
) -> Result<(InferenceAuthority, DecisionProfileBinding, DecisionScope), StoreError> {
    let authority = operation.authority()?;
    let request = &operation.request;
    let binding: DecisionProfileBinding =
        serde_json::from_value(request["decision_profile_binding"].clone())
            .map_err(|_| StoreError::InvalidRequest("Invalid stored decision binding"))?;
    let original: InferenceRequest = serde_json::from_value(request.clone())
        .map_err(|_| StoreError::InvalidRequest("Invalid frozen decision request"))?;
    let invalid = || StoreError::Conflict("The inference has no matching decision authority");
    if authority.requester_user_id.is_none()
        || authority.manual_driver
        || authority.messenger_origin != binding.dream_agent().is_some()
        || original.llm_id != binding.primary_llm_id()
        || !matches!(original.output, Output::Decision { .. })
    {
        return Err(invalid());
    }
    let (work_id, work_attempt_id, agent_id) = match original.origin {
        InferenceOrigin::Standalone
            if binding.is_direct_profile()
                && authority.authenticated_direct
                && authority.origin_claim.is_none()
                && original.purpose == PURPOSE
                && original.run_id == operation.id
                && request["agent_id"].is_null() =>
        {
            (None, None, None)
        }
        InferenceOrigin::Standalone if binding.lab_run().is_some() => {
            if !owns_lab_decision(operation.id, &original, &authority, &binding, request) {
                return Err(invalid());
            }
            (None, None, None)
        }
        InferenceOrigin::Standalone if binding.process_reply_agent().is_some() => {
            let agent = binding.process_reply_agent().ok_or_else(invalid)?;
            if !Turns::owns_reply_decision(
                operation.id, &original, &authority, &binding, request,
            ) || request["agent_id"].as_i64() != Some(i64::from(agent)) {
                return Err(invalid());
            }
            (None, None, Some(agent))
        }
        InferenceOrigin::Standalone if binding.process_agent().is_some() => {
            let agent = binding.process_agent().ok_or_else(invalid)?;
            if !crate::app::inference::process::owns_gate(operation.id, &original, &authority, &binding)
                || request["agent_id"].as_i64() != Some(i64::from(agent))
            {
                return Err(invalid());
            }
            (None, None, Some(agent))
        }
        InferenceOrigin::Standalone if binding.dream_agent().is_some() => {
            let agent = binding.dream_agent().ok_or_else(invalid)?;
            if !(message_source().owns)(operation.id, &original, &authority, &binding)
                || request["agent_id"].as_i64() != Some(i64::from(agent))
            {
                return Err(invalid());
            }
            (None, None, Some(agent))
        }
        InferenceOrigin::Standalone if binding.contact_agent().is_some() => {
            let agent = binding.contact_agent().ok_or_else(invalid)?;
            if !crate::app::inference::contact::owns_decision(
                operation.id,
                &original,
                &authority,
                &binding,
            ) || request["agent_id"].as_i64() != Some(i64::from(agent))
            {
                return Err(invalid());
            }
            (None, None, Some(agent))
        }
        InferenceOrigin::Standalone if binding.question_scope().is_some() => {
            let (agent,_,_,_)=binding.question_scope().ok_or_else(invalid)?;
            if !crate::app::inference::decision_router::owns_question(operation.id,&original,&authority)
                || request["agent_id"].as_i64()!=Some(i64::from(agent)) {return Err(invalid())}
            (None,None,Some(agent))
        }
        InferenceOrigin::Standalone if binding.memory_scope().is_some() => {
            let (agent, _) = binding.memory_scope().ok_or_else(invalid)?;
            if !(crate::app::inference::source_requests::sources().owns_duplicate)(operation.id, &original, &authority)
                || request["agent_id"].as_i64() != Some(i64::from(agent))
            {
                return Err(invalid());
            }
            (None, None, Some(agent))
        }
        InferenceOrigin::Standalone if binding.goal_agent_id().is_some() => {
            let scope =
                (crate::app::inference::source_requests::sources().tracking_scope)(operation.id, &original, &authority).map_err(|_| invalid())?;
            if binding.goal_agent_id() != Some(scope.agent_id)
                || request["agent_id"].as_i64() != Some(i64::from(scope.agent_id))
            {
                return Err(invalid());
            }
            (
                Some(scope.work_id),
                Some(scope.attempt_id),
                Some(scope.agent_id),
            )
        }
        InferenceOrigin::Work {
            work_id,
            attempt_id,
        } if binding.is_work_dispatch()
            && !authority.authenticated_direct
            && authority.origin_claim.is_some()
            && authority.source_kind.as_deref() == Some("work")
            && authority.source_id.as_deref() == Some(work_id.to_string().as_str())
            && original.purpose == WORK_PURPOSE =>
        {
            let agent = request["agent_id"]
                .as_i64()
                .and_then(|id| i32::try_from(id).ok())
                .filter(|id| *id > 0)
                .ok_or_else(invalid)?;
            (Some(work_id), Some(attempt_id), Some(agent))
        }
        _ => return Err(invalid()),
    };
    Ok((
        authority,
        binding,
        DecisionScope {
            request: original,
            work_id,
            work_attempt_id,
            agent_id,
        },
    ))
}

fn decision_request_trace(
    operation: &Operation,
    binding: &DecisionProfileBinding,
    predecessor: Option<Uuid>,
) -> Result<Value, StoreError> {
    let mut request = operation.request.clone();
    if binding.contact_agent().is_none()
        && binding.lab_run().is_none()
        && binding.process_agent().is_none()
        && binding.process_reply_agent().is_none()
        && binding.dream_agent().is_none()
    {
        request["correlation_ref"] = json!(binding.selector);
    }
    if let Some(id) = predecessor
        && let Some((_, model)) = binding.decision_alternate()
    {
        request["decision_leg"] = json!("alternate");
        request["decision_predecessor"] = json!(id);
        request["llm_id"] = json!(model);
    } else if let Some(id) = predecessor {
        let invalid = |_| StoreError::InvalidRequest("Invalid frozen decision request");
        let original: InferenceRequest =
            serde_json::from_value(operation.request.clone()).map_err(invalid)?;
        let Output::Decision { questions } = &original.output else {
            return Err(StoreError::InvalidRequest(
                "Invalid frozen decision questions",
            ));
        };
        let alternate = text_request(&original, binding, questions)
            .map_err(|error| StoreError::Admission(AdmissionError::Inference(error)))?;
        let Value::Object(effective) = serde_json::to_value(&alternate).map_err(invalid)? else {
            return Err(StoreError::InvalidRequest(
                "Invalid effective decision request",
            ));
        };
        request
            .as_object_mut()
            .ok_or(StoreError::InvalidRequest(
                "Invalid frozen decision request",
            ))?
            .extend(effective);
        request["decision_leg"] = json!("text");
        request["decision_predecessor"] = json!(id);
        request["reasoning_effort"] = alternate
            .parameters
            .additional
            .get("reasoning_effort")
            .cloned()
            .unwrap_or(Value::Null);
    } else {
        request["decision_leg"] = json!("native");
    }
    Ok(request)
}

async fn eligible_predecessor(
    connection: &mut PgConnection,
    lease: &Lease,
    binding: &DecisionProfileBinding,
    scope: &DecisionScope,
    requester: i32,
    call_id: Uuid,
) -> Result<String, StoreError> {
    let reason: Option<String> = sqlx::query_scalar(
        "SELECT terminal.payload#>>'{result,metadata,decision_fallback_reason}'
           FROM llm_calls c
           JOIN llm_call_events request ON request.call_id=c.id AND request.sequence=1
           JOIN llm_call_events terminal ON terminal.call_id=c.id AND terminal.sequence=2
          WHERE c.id=$1 AND c.inference_attempt_id=$2 AND c.status='failed'
            AND c.llm_id=$3 AND c.requester_user_id=$4 AND c.finish_reason=$5 AND c.purpose=$6
            AND c.agent_run_id=$7 AND c.provider_code=$11 AND NOT c.stream
            AND c.work_id IS NOT DISTINCT FROM $8 AND c.work_attempt_id IS NOT DISTINCT FROM $9
            AND c.agent_id IS NOT DISTINCT FROM $10
            AND request.payload->>'runtime'='rust'
            AND request.payload#>>'{request,decision_leg}'='native' AND terminal.payload->>'kind'='result'
            AND (SELECT count(*) FROM llm_calls WHERE inference_attempt_id=$2)=1",
    )
    .bind(call_id)
    .bind(lease.attempt_id)
    .bind(binding.primary_llm_id())
    .bind(requester)
    .bind(UNAVAILABLE)
    .bind(&scope.request.purpose)
    .bind(scope.request.run_id)
    .bind(scope.work_id)
    .bind(scope.work_attempt_id)
    .bind(scope.agent_id)
    .bind(binding.primary_provider_code())
    .fetch_optional(connection)
    .await?
    .flatten();
    reason.ok_or(StoreError::Conflict(
        "The decision has no eligible native predecessor",
    ))
}

enum DecisionLeg {
    Native,
    Backup,
    Text,
}

async fn decision_leg(
    connection: &mut PgConnection,
    lease: &Lease,
    operation: &Operation,
    binding: &DecisionProfileBinding,
    scope: &DecisionScope,
    call_id: Uuid,
) -> Result<DecisionLeg, StoreError> {
    let leg: Option<(String, Value, bool)> = sqlx::query_as(
        "SELECT request.payload#>>'{request,decision_leg}',request.payload#>'{request,llm_id}',c.stream
         FROM llm_calls c JOIN llm_call_events request ON request.call_id=c.id AND request.sequence=1
         WHERE c.id=$1 AND c.inference_attempt_id=$2 AND c.agent_run_id=$3
           AND c.requester_user_id=$4 AND c.purpose=$5
           AND c.work_id IS NOT DISTINCT FROM $6 AND c.work_attempt_id IS NOT DISTINCT FROM $7
           AND c.agent_id IS NOT DISTINCT FROM $8
           AND c.conversation_round_id IS NOT DISTINCT FROM $9
           AND c.deep_session_id IS NULL AND c.deep_submission_id IS NULL
           AND request.payload->>'runtime'='rust'
           AND request.payload#>>'{request,decision_leg}' IS NOT NULL",
    )
    .bind(call_id)
    .bind(lease.attempt_id)
    .bind(scope.request.run_id)
    .bind(operation.requester_user_id)
    .bind(&scope.request.purpose)
    .bind(scope.work_id)
    .bind(scope.work_attempt_id)
    .bind(scope.agent_id)
    .bind(binding.process_reply_agent().map(|_| scope.request.run_id))
    .fetch_optional(connection)
    .await?;
    match leg {
        Some((leg, model, false))
            if leg == "native" && model == json!(binding.primary_llm_id()) =>
        {
            Ok(DecisionLeg::Native)
        }
        Some((leg, model, false))
            if leg == "alternate"
                && binding
                    .decision_alternate()
                    .is_some_and(|(_, id)| model == json!(id)) =>
        {
            Ok(DecisionLeg::Backup)
        }
        Some((leg, model, true))
            if leg == "text"
                && binding
                    .text_fallback_llm_id()
                    .is_some_and(|id| model == json!(id)) =>
        {
            Ok(DecisionLeg::Text)
        }
        _ => Err(StoreError::Conflict(
            "The call does not belong to the frozen decision",
        )),
    }
}

fn valid_trace_value(value: &str) -> Option<&str> {
    (!value.trim().is_empty()
        && value.chars().count() <= 300
        && !value.chars().any(char::is_control))
    .then_some(value)
}

async fn persist_decision_trace(
    connection: &mut PgConnection,
    call_id: Uuid,
    trace: DecisionTrace<'_>,
) -> Result<(), StoreError> {
    sqlx::query(
        "UPDATE llm_calls SET effective_model=COALESCE($2,effective_model),
         upstream_request_id=$3 WHERE id=$1",
    )
    .bind(call_id)
    .bind(valid_trace_value(trace.effective_model))
    .bind(trace.upstream_request_id.and_then(valid_trace_value))
    .execute(connection)
    .await?;
    Ok(())
}
