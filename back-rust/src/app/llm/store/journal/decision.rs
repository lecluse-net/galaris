use serde_json::{Value, json};
use sqlx::{PgConnection, Postgres, Transaction};
use uuid::Uuid;

use crate::app::{
    agent::contracts::{InferenceRequest, Output},
    llm::{
        decision_execution::text_request,
        model_admission::{
            AdmissionError,
            decision::{DecisionPermit, DecisionProfileBinding, lock_decision_admission},
        },
    },
};

use super::{
    AIResult, CallAccounting, CallAdmission, InferenceAuthority, InferenceState, InferenceStore,
    Lease, Operation, StoreError, allows_next_call, database_now, finish_call_in,
    finish_owned_attempt, insert_physical_call, lock_open_call, validate_admission, verify_lease,
};

#[cfg(test)]
mod tests;

const PURPOSE: &str = "profile.decision";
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
        lease: &Lease,
        binding: &DecisionProfileBinding,
        permit: &DecisionPermit,
        admission: &CallAdmission<'_>,
        predecessor: Option<Uuid>,
    ) -> Result<Uuid, StoreError> {
        let (operation, _) = verify_lease(transaction, lease).await?;
        let (authority, frozen) = decision_scope(&operation)?;
        let following = predecessor.is_some();
        if binding != &frozen
            || admission.llm_id != permit.llm_id()
            || admission.provider_id != permit.provider_id()
            || admission.model != permit.model_name()
            || permit.is_text_fallback() != following
            || (following && binding.text_fallback_llm_id() != Some(admission.llm_id))
            || (!following && admission.llm_id != binding.primary_llm_id())
            || (!following && admission.provider_code != Some("openrouter"))
            || admission.run_id != operation.id
            || admission.purpose != PURPOSE
            || admission.codex.is_some()
            || admission.agent_id.is_some()
            || admission.task_id.is_some()
            || admission.task_attempt_id.is_some()
            || admission.conversation_round_id.is_some()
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
            Some(id) => {
                Some(eligible_predecessor(transaction, lease, binding, recipient, id).await?)
            }
            None => {
                let exists: bool = sqlx::query_scalar(
                    "SELECT EXISTS(SELECT 1 FROM llm_calls WHERE inference_attempt_id=$1)",
                )
                .bind(lease.attempt_id)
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
        if operation.deadline_expired(database_now(transaction).await?) {
            return Err(StoreError::Conflict("The decision no longer admits calls"));
        }
        let request = decision_request_trace(&operation, binding, predecessor)?;
        let id = insert_physical_call(
            transaction,
            Some(lease),
            &authority,
            &request,
            admission,
            started_at,
            following,
        )
        .await?;
        if let Some(reason) = reason {
            sqlx::query(
                "UPDATE llm_calls SET fallback_profile_id=$2,fallback_from_llm_id=$3,fallback_reason=$4
                 WHERE id=$1",
            )
            .bind(id)
            .bind(binding.profile_id)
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
        let (_, binding) = decision_scope(&operation)?;
        if operation.status != InferenceState::Running
            || operation.deadline_expired(database_now(&mut transaction).await?)
            || !binding.has_text_fallback()
            || !allows_next_call(&operation.request, 1)
            || lock_open_call(&mut transaction, Some(lease.attempt_id), call_id).await? != 1
            || !matches!(
                decision_leg(&mut transaction, lease, &operation, &binding, call_id).await?,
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
        let (_, binding) = decision_scope(&operation)?;
        lock_open_call(&mut transaction, Some(lease.attempt_id), call_id).await?;
        let leg = decision_leg(&mut transaction, lease, &operation, &binding, call_id).await?;
        if let Some(trace) = trace {
            if !matches!(leg, DecisionLeg::Native) {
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
        finish_call_in(
            &mut transaction,
            Some(lease),
            call_id,
            result,
            accounting,
            cancelled,
        )
        .await?;
        let status =
            finish_owned_attempt(&mut transaction, &operation, &attempt, result, interrupted)
                .await?;
        transaction.commit().await?;
        Ok(status)
    }
}

fn decision_scope(
    operation: &Operation,
) -> Result<(InferenceAuthority, DecisionProfileBinding), StoreError> {
    let authority = operation.authority()?;
    let request = &operation.request;
    let binding: DecisionProfileBinding =
        serde_json::from_value(request["decision_profile_binding"].clone())
            .map_err(|_| StoreError::InvalidRequest("Invalid stored decision binding"))?;
    if !authority.authenticated_direct
        || authority.requester_user_id.is_none()
        || authority.origin_claim.is_some()
        || authority.manual_driver
        || authority.messenger_origin
        || request.pointer("/origin/kind").and_then(Value::as_str) != Some("standalone")
        || request["purpose"] != PURPOSE
        || request["run_id"] != json!(operation.id)
        || request["llm_id"] != json!(binding.primary_llm_id())
        || request.pointer("/output/kind").and_then(Value::as_str) != Some("decision")
        || !request["agent_id"].is_null()
    {
        return Err(StoreError::Conflict(
            "The inference has no direct profile decision authority",
        ));
    }
    Ok((authority, binding))
}

fn decision_request_trace(
    operation: &Operation,
    binding: &DecisionProfileBinding,
    predecessor: Option<Uuid>,
) -> Result<Value, StoreError> {
    let mut request = operation.request.clone();
    request["correlation_ref"] = json!(binding.selector);
    if let Some(id) = predecessor {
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
        let Value::Object(effective) = serde_json::to_value(alternate).map_err(invalid)? else {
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
        request["reasoning_effort"] = json!(binding.reasoning_effort);
    } else {
        request["decision_leg"] = json!("native");
    }
    Ok(request)
}

async fn eligible_predecessor(
    connection: &mut PgConnection,
    lease: &Lease,
    binding: &DecisionProfileBinding,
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
            AND c.agent_run_id=$7 AND c.provider_code='openrouter' AND NOT c.stream
            AND request.payload->>'runtime'='rust'
            AND request.payload#>>'{request,decision_leg}'='native' AND terminal.payload->>'kind'='result'
            AND (SELECT count(*) FROM llm_calls WHERE inference_attempt_id=$2)=1",
    )
    .bind(call_id)
    .bind(lease.attempt_id)
    .bind(binding.primary_llm_id())
    .bind(requester)
    .bind(UNAVAILABLE)
    .bind(PURPOSE)
    .bind(lease.inference_id)
    .fetch_optional(connection)
    .await?
    .flatten();
    reason.ok_or(StoreError::Conflict(
        "The decision has no eligible native predecessor",
    ))
}

enum DecisionLeg {
    Native,
    Text,
}

async fn decision_leg(
    connection: &mut PgConnection,
    lease: &Lease,
    operation: &Operation,
    binding: &DecisionProfileBinding,
    call_id: Uuid,
) -> Result<DecisionLeg, StoreError> {
    let leg: Option<(String, Value, bool)> = sqlx::query_as(
        "SELECT request.payload#>>'{request,decision_leg}',request.payload#>'{request,llm_id}',c.stream
         FROM llm_calls c JOIN llm_call_events request ON request.call_id=c.id AND request.sequence=1
         WHERE c.id=$1 AND c.inference_attempt_id=$2 AND c.agent_run_id=$3
           AND c.requester_user_id=$4 AND c.purpose=$5
           AND c.agent_id IS NULL AND c.task_id IS NULL AND c.task_attempt_id IS NULL
           AND c.conversation_round_id IS NULL AND c.deep_session_id IS NULL AND c.deep_submission_id IS NULL
           AND request.payload->>'runtime'='rust'
           AND request.payload#>>'{request,decision_leg}' IS NOT NULL",
    )
    .bind(call_id)
    .bind(lease.attempt_id)
    .bind(operation.id)
    .bind(operation.requester_user_id)
    .bind(PURPOSE)
    .fetch_optional(connection)
    .await?;
    match leg {
        Some((leg, model, false))
            if leg == "native" && model == json!(binding.primary_llm_id()) =>
        {
            Ok(DecisionLeg::Native)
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
