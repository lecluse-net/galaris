use serde_json::{Value, json};
use sqlx::{Postgres, Transaction};
use uuid::Uuid;

use crate::app::{
    harness::contracts::{InferenceOrigin, InferenceRequest},
    llm::model_admission::lock_native_codex_physical_admission,
};

use super::{
    AIResult, CallAccounting, CallAdmission, InferenceState, InferenceStore, Lease, Operation,
    StoreError, allows_next_call, database_now, finish_call_in, insert_physical_call,
    lock_open_call,
    retry::{PhysicalCalls, admit_retry, physical_calls, retry_predecessor},
    validate_admission, verify_lease,
};

const REJECTED_AUTHENTICATION: &str = "codex_auth_rejected";

impl InferenceStore {
    /// Accept only a managed Codex 401 that the driver observed before output.
    pub(crate) async fn settle_codex_rejection(
        &self,
        lease: &Lease,
        call_id: Uuid,
        result: &AIResult,
        mut accounting: CallAccounting,
    ) -> Result<bool, StoreError> {
        if result.success
            || !result.messages.is_empty()
            || !result.result.is_empty()
            || result.structured_output.is_some()
        {
            return Ok(false);
        }
        let mut transaction = self.pool.begin().await?;
        let (operation, _) = verify_lease(&mut transaction, lease).await?;
        let Some(scope) = codex_scope(&operation)? else {
            return Ok(false);
        };
        if codex_calls_available(&mut transaction, lease, &operation, scope)
            .await?
            .is_none()
            || lock_open_call(&mut transaction, Some(lease.attempt_id), call_id).await? != 1
            || (operation.request.get("run_file").is_some()
                && super::super::stream::highwater(operation.id, lease.attempt_id).await? > 0)
        {
            return Ok(false);
        }
        let eligible: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM llm_calls WHERE id=$1 AND provider_code='openai-codex'
             AND requester_user_id=$2 AND conversation_round_id IS NOT DISTINCT FROM $3
             AND work_id IS NULL AND work_attempt_id IS NULL AND deep_session_id IS NULL
             AND deep_submission_id IS NULL)",
        )
        .bind(call_id)
        .bind(operation.requester_user_id)
        .bind(scope.round_id())
        .fetch_one(&mut *transaction)
        .await?;
        if !eligible {
            return Ok(false);
        }
        let mut rejected = result.clone();
        rejected
            .metadata
            .insert("provider_http_status".into(), json!(401));
        rejected
            .metadata
            .insert("retry_kind".into(), json!(REJECTED_AUTHENTICATION));
        accounting.finish_reason = Some(REJECTED_AUTHENTICATION.into());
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

    /// Repeat admission for the same provider/model after the managed refresh.
    pub(crate) async fn start_codex_retry_in(
        &self,
        transaction: &mut Transaction<'_, Postgres>,
        lease: &Lease,
        rejected_call: Uuid,
        admission: &CallAdmission<'_>,
    ) -> Result<Uuid, StoreError> {
        let (operation, _) = verify_lease(transaction, lease).await?;
        if admission.provider_code != Some("openai-codex")
            || !admission
                .codex
                .is_some_and(|proof| !proof.is_native_round() && proof.is_rejected_call_retry())
            || codex_scope(&operation)? != Some(CodexScope::Standalone)
            || codex_calls_available(transaction, lease, &operation, CodexScope::Standalone)
                .await?
                .is_none()
        {
            return Err(StoreError::Conflict(
                "The inference no longer admits a Codex resend",
            ));
        }
        validate_admission(admission)?;
        let preceding = retry_predecessor(
            transaction,
            lease,
            rejected_call,
            REJECTED_AUTHENTICATION,
            admission,
        )
        .await?;
        admit_retry(
            transaction,
            lease,
            &operation,
            admission,
            preceding,
            "codex_retry_of",
            rejected_call,
        )
        .await
    }

    /// The caller authorizes the frozen native Conversation round and its
    /// numbered call allowance in this same transaction.
    pub(crate) async fn start_native_codex_call_in(
        &self,
        transaction: &mut Transaction<'_, Postgres>,
        lease: &Lease,
        request: &InferenceRequest,
        admission: &CallAdmission<'_>,
        rejected_call: Option<Uuid>,
    ) -> Result<Uuid, StoreError> {
        let (operation, _) = verify_lease(transaction, lease).await?;
        let Some(CodexScope::NativeRound(round_id)) = codex_scope(&operation)? else {
            return Err(StoreError::Conflict(
                "The inference has no native subscription authority",
            ));
        };
        let authority = operation.authority()?;
        let Some(proof) = admission.codex else {
            return Err(StoreError::Conflict(
                "The model has no native subscription admission",
            ));
        };
        let source = proof.native_round_source().ok_or(StoreError::Conflict(
            "The model has no native subscription authority",
        ))?;
        if admission.provider_code != Some("openai-codex")
            || proof.is_rejected_call_retry() != rejected_call.is_some()
            || !source.matches_journal(lease.inference_id, &authority, admission.agent_id, request)
            || admission.conversation_round_id != Some(round_id)
            || admission.run_id != request.run_id
            || admission.llm_id != request.llm_id
            || admission.purpose != request.purpose
            || admission.priority != 1
            || admission.work_id.is_some()
            || admission.work_attempt_id.is_some()
            || admission.deep_session_id.is_some()
            || admission.deep_submission_id.is_some()
            || !matches_frozen_request(&operation.request, request)?
        {
            return Err(StoreError::Conflict(
                "The subscription differs from the frozen native round",
            ));
        }
        validate_admission(admission)?;
        let scope = CodexScope::NativeRound(round_id);
        let Some(calls) = codex_calls_available(transaction, lease, &operation, scope).await?
        else {
            return Err(StoreError::Conflict(
                "The native round no longer admits the subscription call",
            ));
        };
        let mut stored_request = operation.request.clone();
        if let Some(rejected_call) = rejected_call {
            retry_predecessor(
                transaction,
                lease,
                rejected_call,
                REJECTED_AUTHENTICATION,
                admission,
            )
            .await?;
            stored_request["codex_retry_of"] = json!(rejected_call);
        } else if calls.total != 0 {
            return Err(StoreError::Conflict(
                "The native round already has a physical call",
            ));
        }
        let started_at = lock_native_codex_physical_admission(
            transaction,
            request,
            admission.provider_id,
            admission.priority,
            proof,
        )
        .await
        .map_err(StoreError::Admission)?;
        verify_lease(transaction, lease).await?;
        if operation.deadline_expired(database_now(transaction).await?) {
            return Err(StoreError::Conflict("The inference no longer admits calls"));
        }
        insert_physical_call(
            transaction,
            super::CallOwner::Worker(lease),
            &authority,
            &stored_request,
            admission,
            started_at,
            true,
        )
        .await
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum CodexScope {
    Standalone,
    NativeRound(Uuid),
}

impl CodexScope {
    fn round_id(self) -> Option<Uuid> {
        match self {
            Self::Standalone => None,
            Self::NativeRound(id) => Some(id),
        }
    }
}

fn codex_scope(operation: &Operation) -> Result<Option<CodexScope>, StoreError> {
    let authority = operation.authority()?;
    let origin: InferenceOrigin = serde_json::from_value(operation.request["origin"].clone())
        .map_err(|_| StoreError::InvalidRequest("Invalid subscription inference origin"))?;
    Ok(match origin {
        InferenceOrigin::Standalone
            if authority.authenticated_direct && authority.origin_claim.is_none() =>
        {
            Some(CodexScope::Standalone)
        }
        InferenceOrigin::Conversation { round_id }
            if authority.source_kind.as_deref() == Some("conversation")
                && authority.has_conversation_inputs()
                && authority.origin_claim.is_some()
                && !authority.authenticated_direct
                && !authority.manual_driver =>
        {
            Some(CodexScope::NativeRound(round_id))
        }
        _ => None,
    })
}

fn matches_frozen_request(stored: &Value, request: &InferenceRequest) -> Result<bool, StoreError> {
    let mut frozen: InferenceRequest = serde_json::from_value(stored.clone())
        .map_err(|_| StoreError::InvalidRequest("Invalid stored native inference request"))?;
    // The worker sets the remaining physical timeout from the absolute deadline.
    frozen.deadline_seconds = request.deadline_seconds;
    let error = |_| StoreError::InvalidRequest("Invalid native inference request");
    Ok(serde_json::to_value(frozen).map_err(error)?
        == serde_json::to_value(request).map_err(error)?)
}

async fn codex_calls_available(
    transaction: &mut Transaction<'_, Postgres>,
    lease: &Lease,
    operation: &Operation,
    scope: CodexScope,
) -> Result<Option<PhysicalCalls>, StoreError> {
    if operation.status != InferenceState::Running
        || operation.deadline_expired(database_now(transaction).await?)
    {
        return Ok(None);
    }
    let calls = physical_calls(transaction, lease).await?;
    let within_limit = match scope {
        CodexScope::Standalone => allows_next_call(&operation.request, calls.total),
        CodexScope::NativeRound(_) => operation
            .authority
            .pointer("/origin_claim/request_limit")
            .and_then(Value::as_i64)
            .is_none_or(|limit| calls.total < limit),
    };
    Ok((calls.codex_retries == 0 && within_limit).then_some(calls))
}
