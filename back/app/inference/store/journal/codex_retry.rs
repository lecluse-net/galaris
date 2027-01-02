use serde_json::{Value, json};
use sqlx::{Postgres, Transaction};
use uuid::Uuid;

use crate::app::{
    inference::contracts::{InferenceOrigin, InferenceRequest},
    inference::model_admission::lock_native_codex_physical_admission,
};

use super::{
    AIResult, CallAccounting, CallAdmission, InferenceState, InferenceStore, Lease, Operation,
    StoreError, allows_next_call, database_now, finish_call_in, insert_physical_call,
    lock_open_call,
    retry::{PhysicalCalls, admit_retry, physical_calls, retry_predecessor},
    validate_admission, verify_lease,
};

const REJECTED_AUTHENTICATION: &str = "codex_auth_rejected";

#[derive(Clone, Copy)]
pub(crate) enum NativeCodexFollowup {
    Refresh(Uuid),
    Tools(Uuid),
}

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
            "SELECT EXISTS(SELECT 1 FROM llm_calls WHERE id=$1 AND provider_code=$6
             AND requester_user_id=$2 AND conversation_round_id IS NOT DISTINCT FROM $3
             AND work_id IS NOT DISTINCT FROM $4 AND work_attempt_id IS NOT DISTINCT FROM $5
             AND deep_session_id IS NULL
             AND deep_submission_id IS NULL)",
        )
        .bind(call_id)
        .bind(operation.requester_user_id)
        .bind(scope.round_id())
        .bind(scope.work().map(|ids| ids.0))
        .bind(scope.work().map(|ids| ids.1))
        .bind(crate::modules::SUBSCRIPTION.code)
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
        let scope =
            codex_scope(&operation)?.ok_or(StoreError::Conflict("Missing connection source"))?;
        if admission.provider_code != Some(crate::modules::SUBSCRIPTION.code)
            || !admission
                .codex
                .is_some_and(|proof| !proof.is_native_round() && proof.is_rejected_call_retry())
            || matches!(scope, CodexScope::NativeRound(_))
            || scope.round_id() != admission.conversation_round_id
            || scope.work() != admission.work_id.zip(admission.work_attempt_id)
            || codex_calls_available(transaction, lease, &operation, scope)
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
        followup: Option<NativeCodexFollowup>,
    ) -> Result<Uuid, StoreError> {
        let (operation, _) = verify_lease(transaction, lease).await?;
        let Some(CodexScope::NativeRound(round_id)) = codex_scope(&operation)? else {
            return Err(StoreError::Conflict(
                "The inference has no native connection authority",
            ));
        };
        let authority = operation.authority()?;
        let Some(proof) = admission.codex else {
            return Err(StoreError::Conflict(
                "The model has no native connection admission",
            ));
        };
        let source = proof.native_round_source().ok_or(StoreError::Conflict(
            "The model has no native connection authority",
        ))?;
        if admission.provider_code != Some(crate::modules::SUBSCRIPTION.code)
            || proof.is_rejected_call_retry()
                != matches!(followup, Some(NativeCodexFollowup::Refresh(_)))
            || !<crate::inference_bindings::Bindings as crate::app::inference::round_requests::RoundSources>::matches_journal(source, lease.inference_id, &authority, admission.agent_id, request)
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
                "The connection differs from the frozen native round",
            ));
        }
        validate_admission(admission)?;
        let scope = CodexScope::NativeRound(round_id);
        let Some(calls) = codex_calls_within_limit(transaction, lease, &operation, scope).await?
        else {
            return Err(StoreError::Conflict(
                "The native round no longer admits the connection call",
            ));
        };
        let mut stored_request = operation.request.clone();
        match followup {
            Some(NativeCodexFollowup::Tools(id)) => {
                retry_predecessor(transaction, lease, id, "tool_calls", admission).await?;
                super::tools::consume_approval(transaction, lease, &operation, id).await?;
                stored_request["tool_continuation_of"] = json!(id);
            }
            Some(NativeCodexFollowup::Refresh(id))
                if calls.total == 1 && calls.codex_retries == 0 =>
            {
                retry_predecessor(transaction, lease, id, REJECTED_AUTHENTICATION, admission)
                    .await?;
                stored_request["codex_retry_of"] = json!(id);
            }
            None if calls.total == 0 => {}
            _ => {
                return Err(StoreError::Conflict(
                    "Invalid native connection predecessor",
                ));
            }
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
    Preparation(Uuid),
    Work(Uuid, Uuid),
}

impl CodexScope {
    fn round_id(self) -> Option<Uuid> {
        match self {
            Self::Standalone | Self::Work(..) => None,
            Self::NativeRound(id) | Self::Preparation(id) => Some(id),
        }
    }

    fn work(self) -> Option<(Uuid, Uuid)> {
        match self {
            Self::Work(work, attempt) => Some((work, attempt)),
            _ => None,
        }
    }
}

fn codex_scope(operation: &Operation) -> Result<Option<CodexScope>, StoreError> {
    let authority = operation.authority()?;
    let origin: InferenceOrigin = serde_json::from_value(operation.request["origin"].clone())
        .map_err(|_| StoreError::InvalidRequest("Invalid model connection origin"))?;
    Ok(match origin {
        InferenceOrigin::Standalone
            if authority.authenticated_direct && authority.origin_claim.is_none() =>
        {
            Some(CodexScope::Standalone)
        }
        InferenceOrigin::Conversation { round_id } if authority.native_chat_claim().is_some() => {
            Some(CodexScope::NativeRound(round_id))
        }
        InferenceOrigin::Conversation { round_id }
            if (crate::app::inference::source_requests::sources().preparation_operation)(
                operation.id,
                &operation.request,
                &authority,
            ) =>
        {
            Some(CodexScope::Preparation(round_id))
        }
        InferenceOrigin::Work {
            work_id,
            attempt_id,
        } if authority.native_work_claim().is_some_and(|proof| {
            proof["inference_id"] == json!(operation.id)
                && proof["claim"]["work_id"] == json!(work_id)
                && proof["claim"]["attempt_id"] == json!(attempt_id)
        }) =>
        {
            Some(CodexScope::Work(work_id, attempt_id))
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
    Ok(
        codex_calls_within_limit(transaction, lease, operation, scope)
            .await?
            .filter(|calls| calls.codex_retries == 0),
    )
}

async fn codex_calls_within_limit(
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
        CodexScope::Standalone | CodexScope::Preparation(_) => {
            allows_next_call(&operation.request, calls.total)
        }
        CodexScope::Work(..) => operation
            .authority
            .pointer("/origin_claim/claim/request_limit")
            .and_then(Value::as_i64)
            .is_none_or(|limit| calls.total < limit),
        CodexScope::NativeRound(_) => operation
            .authority
            .pointer("/origin_claim/request_limit")
            .and_then(Value::as_i64)
            .is_none_or(|limit| calls.total < limit),
    };
    Ok(within_limit.then_some(calls))
}
