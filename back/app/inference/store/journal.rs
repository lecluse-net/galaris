//! Physical calls and their journal share the operation and lease locks.

use serde_json::{Value, json};
use sqlx::{PgConnection, PgPool, Postgres, Transaction};
use uuid::Uuid;

use super::super::{call_realtime::notify_llm_call, contracts::Usage};

use super::super::model_admission::{
    CodexAdmission, WorkSource, insert_permit, lock_physical_admission, release_permit,
};
use super::{
    AIMessage, AIResult, InferenceAuthority, InferenceState, InferenceStore, Lease, Operation,
    StoreError, database_now, finish_owned_attempt, next_event_sequence, notify_changed,
    partial_result, result_payload, validate_authority, verify_lease,
};
use crate::app::inference::chat_proxy::{
    ExternalProtocol, NATIVE_RESPONSES_DOCUMENT, is_responses_stream_request, protocol_request,
};

mod codex_retry;
mod content;
mod decision;
mod embedding;
mod gateway;
mod incident;
mod late_cost;
mod output_retry;
mod personal_audio;
mod profile_fallback;
mod responses;
mod retry;
pub(crate) mod specialist;
mod tools;
pub(crate) mod voice;
mod work_recovery;
#[cfg(test)]
pub(crate) use content::physical_results;
pub(crate) use content::{
    freeze_content, hydrate_trace, hydrate_traces, read_content, trace_references,
};
pub(crate) use decision::{DecisionTrace, DecisionUnavailableReason};
pub(crate) use gateway::{GatewayFallback, check_gateway_attempt};
pub(crate) use codex_retry::NativeCodexFollowup;
pub(crate) use output_retry::{OutputRetryDecision, OutputRetryTicket};
pub(crate) use profile_fallback::ProfileFallbackReason;

const RESPONSES_REJECTED: &str = "responses_protocol_rejected";

pub(crate) struct CallAdmission<'a> {
    pub llm_id: i32,
    pub provider_id: i32,
    pub priority: i32,
    pub provider_name: &'a str,
    pub provider_code: Option<&'a str>,
    pub model: &'a str,
    pub run_id: Uuid,
    pub work_id: Option<Uuid>,
    pub work_attempt_id: Option<Uuid>,
    pub conversation_round_id: Option<Uuid>,
    pub deep_session_id: Option<Uuid>,
    pub deep_submission_id: Option<Uuid>,
    pub agent_id: Option<i32>,
    pub purpose: &'a str,
    pub codex: Option<&'a CodexAdmission>,
}

#[derive(Clone)]
pub(crate) struct CallAccounting {
    pub upstream_request_id: Option<String>,
    pub cost: f64,
    pub inference_cost: f64,
    pub cost_estimated: bool,
    pub is_subscription: bool,
    pub finish_reason: Option<String>,
    pub cost_evidence: Option<Value>,
}

/// A physical call admitted directly by a trusted runtime bridge.
pub(crate) struct DetachedCall {
    id: Uuid,
    gateway: Option<gateway::Trace>,
}

impl DetachedCall {
    fn new(id: Uuid) -> Self {
        Self { id, gateway: None }
    }

    pub(crate) fn id(&self) -> Uuid {
        self.id
    }
}

impl Default for CallAccounting {
    fn default() -> Self {
        Self {
            upstream_request_id: None,
            cost: 0.0,
            inference_cost: 0.0,
            cost_estimated: true,
            is_subscription: false,
            finish_reason: None,
            cost_evidence: None,
        }
    }
}

impl InferenceStore {
    pub(in crate::app::inference) async fn warn_context(
        &self,
        call_id: Uuid,
        llm_id: i32,
        warning: Option<crate::app::inference::context_warning::ContextWarning>,
    ) {
        let Some(warning) = warning else { return };
        tracing::warn!(
            %call_id, llm_id,
            estimated_input_tokens = warning.estimated_input_tokens,
            context_length = warning.context_length,
            "Estimated prompt size exceeds the model context window. Sending the request unchanged."
        );
        // A supervision write must never decide whether the provider is called.
        let publish = async {
            let mut tx = self.pool.begin().await?;
            let updated = sqlx::query(
                "UPDATE llm_calls SET usage=usage || $2, updated_at=clock_timestamp()
                 WHERE id=$1 AND status='running'",
            )
            .bind(call_id)
            .bind(json!({"context_warning": warning}))
            .execute(&mut *tx).await?;
            if updated.rows_affected() != 0 {
                notify_llm_call(&mut tx, call_id).await?;
            }
            tx.commit().await
        };
        if publish.await.is_err() {
            tracing::warn!(%call_id, "Could not publish the prompt size warning");
        }
    }

    #[cfg(test)]
    pub(crate) async fn start_call(
        &self,
        lease: &Lease,
        admission: &CallAdmission<'_>,
    ) -> Result<Uuid, StoreError> {
        let mut transaction = self.pool.begin().await?;
        let id = self
            .start_call_in(&mut transaction, lease, admission)
            .await?;
        transaction.commit().await?;
        Ok(id)
    }

    /// The caller can revalidate the domain lease in this same transaction.
    pub(crate) async fn start_call_in(
        &self,
        transaction: &mut Transaction<'_, Postgres>,
        lease: &Lease,
        admission: &CallAdmission<'_>,
    ) -> Result<Uuid, StoreError> {
        start_owned_call(transaction, lease, admission, None).await
    }

    /// The caller revalidates the domain lease as for the first physical call.
    pub(crate) async fn start_fallback_call_in(
        &self,
        transaction: &mut Transaction<'_, Postgres>,
        lease: &Lease,
        rejected_call: Uuid,
        admission: &CallAdmission<'_>,
    ) -> Result<Uuid, StoreError> {
        start_owned_call(transaction, lease, admission, Some(rejected_call)).await
    }

    /// Close a rejected Responses request before a separately admitted Chat call.
    /// A concurrent command or expired deadline yields false for normal settlement.
    pub(crate) async fn settle_protocol_rejection(
        &self,
        lease: &Lease,
        call_id: Uuid,
        result: &AIResult,
        http_status: u16,
    ) -> Result<bool, StoreError> {
        if !matches!(http_status, 400 | 404 | 422)
            || result.success
            || !result.messages.is_empty()
            || !result.result.is_empty()
            || result.structured_output.is_some()
        {
            return Err(StoreError::InvalidRequest("Invalid Responses rejection"));
        }
        let mut transaction = self.pool.begin().await?;
        let (operation, _) = verify_lease(&mut transaction, lease).await?;
        if operation.status != InferenceState::Running
            || operation.deadline_expired(database_now(&mut transaction).await?)
            || !allows_follow_up(&operation.request)
        {
            return Ok(false);
        }
        let first = lock_open_call(&mut transaction, Some(lease.attempt_id), call_id).await?;
        let eligible: bool = sqlx::query_scalar(
            "SELECT count(*)=1 AND bool_or(id=$2 AND provider_code=ANY($3))
             FROM llm_calls WHERE inference_attempt_id=$1",
        )
        .bind(lease.attempt_id)
        .bind(call_id)
        .bind(crate::app::inference::adapters::CHAT_FALLBACK.as_slice())
        .fetch_one(&mut *transaction)
        .await?;
        // The only event so far must be transport admission. Any assistant
        // output or a second call prevents automatic resubmission.
        if first != 1
            || !eligible
            || (operation.request.get("run_file").is_some()
                && super::stream::highwater(operation.id, lease.attempt_id).await? > 0)
        {
            return Err(StoreError::Conflict("The call cannot fall back to Chat"));
        }
        let mut rejected = result.clone();
        rejected.usage = Usage::default();
        rejected.cost = 0.0;
        rejected
            .metadata
            .insert("provider_http_status".into(), json!(http_status));
        rejected
            .metadata
            .insert("provider_protocol".into(), json!("responses"));
        let accounting = CallAccounting {
            finish_reason: Some(RESPONSES_REJECTED.to_owned()),
            cost_evidence: Some(json!({
                "version": "llm-cost/v1",
                "currency": "USD",
                "source": "unknown"
            })),
            ..CallAccounting::default()
        };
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

    /// Bridges verify their own domain lease before admitting a physical call.
    #[cfg(test)]
    pub(crate) async fn start_detached_call_in(
        &self,
        transaction: &mut Transaction<'_, Postgres>,
        authority: &InferenceAuthority,
        request: &Value,
        admission: &CallAdmission<'_>,
        inference_attempt: Option<Uuid>,
    ) -> Result<DetachedCall, StoreError> {
        self.start_gateway_call_in(transaction, authority, request, admission, inference_attempt, None).await
    }

    pub(crate) async fn start_gateway_call_in(
        &self,
        transaction: &mut Transaction<'_, Postgres>,
        authority: &InferenceAuthority,
        request: &Value,
        admission: &CallAdmission<'_>,
        inference_attempt: Option<Uuid>,
        fallback: Option<&GatewayFallback>,
    ) -> Result<DetachedCall, StoreError> {
        validate_admission(admission)?;
        validate_authority(authority)?;
        if admission.codex.is_some_and(|proof| !matches!(proof.work_source(),
            Some(WorkSource::Gateway(source)) if source.matches(admission, inference_attempt)))
            || !request.is_object()
            || [
                "run_file",
                "gateway_attempt",
                "alternate_ref",
                "api_key",
                "authorization",
                "credential",
                "headers",
                "oauth_credentials",
            ]
            .into_iter()
            .any(|key| request.get(key).is_some())
        {
            return Err(StoreError::InvalidRequest(
                "Invalid physical inference request",
            ));
        }
        let parent = check_gateway_attempt(
            transaction,
            inference_attempt,
            authority.requester_user_id,
            admission,
            &request["origin"],
            fallback,
        )
        .await?;
        let started_at = lock_physical_admission(
            transaction,
            admission.provider_id,
            admission.llm_id,
            admission.priority,
            authority.requester_user_id,
            admission.conversation_round_id,
            admission.codex,
        )
        .await
        .map_err(StoreError::Admission)?;
        // No file work for a queued request. Validate the attempt first and
        // keep the same lock order across admission and settlement.
        let mut projection = gateway::project(parent, inference_attempt, request, admission).await?;
        if let (Some((_, header)), Some(retry)) = (&mut projection, fallback) {
            header["profile_fallback_from_call"] = json!(retry.primary);
        }
        let stored = projection.as_ref().map_or(request, |(_, header)| header);
        let id = insert_physical_call(
            transaction,
            CallOwner::Gateway(inference_attempt),
            authority,
            stored,
            admission,
            started_at,
            true,
        )
        .await?;
        if let Some(retry) = fallback {
            sqlx::query("UPDATE llm_calls SET fallback_profile_id=$2,
                fallback_from_llm_id=(SELECT llm_id FROM llm_calls WHERE id=$3),fallback_reason=$4 WHERE id=$1")
                .bind(id).bind(retry.model.profile_id).bind(retry.primary)
                .bind(retry.reason.audit_reason().ok_or(StoreError::LostLease)?)
                .execute(&mut **transaction).await?;
        }
        Ok(DetachedCall {
            id,
            gateway: projection.map(|(trace, _)| trace),
        })
    }

    pub(crate) async fn append_message(
        &self,
        lease: &Lease,
        call_id: Uuid,
        message: &AIMessage,
    ) -> Result<(), StoreError> {
        let mut transaction = self.pool.begin().await?;
        let (operation, _) = verify_lease(&mut transaction, lease).await?;
        if operation.request.get("run_file").is_some() {
            return Err(StoreError::Conflict("This execution uses a private stream"));
        }
        record_message(&mut transaction, Some(lease), call_id, message).await?;
        transaction.commit().await?;
        Ok(())
    }

    pub(crate) async fn append_detached_message(
        &self,
        call: &DetachedCall,
        message: &AIMessage,
    ) -> Result<(), StoreError> {
        if let Some(trace) = &call.gateway {
            // These are provider blocks, including private tool arguments.
            // Only the owning driver can publish a verified user message.
            trace.observe(message);
            return Ok(());
        }
        let mut transaction = self.pool.begin().await?;
        verify_detached_permit(&mut transaction, call.id()).await?;
        record_message(&mut transaction, None, call.id(), message).await?;
        transaction.commit().await?;
        Ok(())
    }

    /// Settle the current physical call and publish the logical terminal result together.
    pub(crate) async fn settle_call(
        &self,
        lease: &Lease,
        call_id: Uuid,
        result: &AIResult,
        accounting: CallAccounting,
        interrupted: bool,
    ) -> Result<InferenceState, StoreError> {
        let mut transaction = self.pool.begin().await?;
        let status = self
            .settle_call_in(
                &mut transaction,
                lease,
                call_id,
                result,
                accounting,
                interrupted,
            )
            .await?;
        transaction.commit().await?;
        Ok(status)
    }

    pub(crate) async fn settle_call_in(
        &self,
        transaction: &mut Transaction<'_, Postgres>,
        lease: &Lease,
        call_id: Uuid,
        result: &AIResult,
        accounting: CallAccounting,
        interrupted: bool,
    ) -> Result<InferenceState, StoreError> {
        let (operation, attempt) = verify_lease(transaction, lease).await?;
        // Chat fences the live attempt through its owner, leaving the inference
        // running while the provider drains. Its next origin check can therefore
        // fail with Forbidden. Only a committed control on this exact attempt
        // distinguishes that cancellation from a genuine loss of access.
        use crate::app::inference::contracts::InferenceError;
        let controlled = !result.success
            && operation.request["purpose"] == "conversation.text"
            && result.metadata.get("error_code").and_then(Value::as_str).is_some_and(|code| {
                code == InferenceError::Forbidden.code() || code == InferenceError::Cancelled.code()
            })
            && super::execution::held_boundary(transaction, operation.id, attempt.id).await?.is_some();
        let mut result = std::borrow::Cow::Borrowed(result);
        if controlled {
            result.to_mut().fail(InferenceError::Cancelled);
        }
        let cancelled = controlled || interrupted
            || matches!(
                operation.status,
                InferenceState::Stopping | InferenceState::Pausing
            );
        let result =
            finish_owned_call(transaction, lease, call_id, &result, accounting, cancelled).await?;
        if is_external_responses(&operation.request, &operation.authority()?)
            && result.success
            && !cancelled
            && let Some(document) = result.metadata.get(NATIVE_RESPONSES_DOCUMENT)
            && let Some(upstream) = response_id(document)
        {
            let model = document["model"].as_str().filter(|model| {
                !model.is_empty() && !model.contains('\0') && model.chars().count() <= 300
            });
            sqlx::query(
                "UPDATE public.llm_calls SET upstream_request_id=$2,
                         effective_model=COALESCE($3,effective_model) WHERE id=$1",
            )
            .bind(call_id)
            .bind(upstream_index(upstream))
            .bind(model)
            .execute(&mut **transaction)
            .await?;
        }
        finish_owned_attempt(transaction, &operation, &attempt, &result, interrupted).await
    }

    pub(crate) async fn settle_detached_call(
        &self,
        call: &DetachedCall,
        result: &AIResult,
        accounting: CallAccounting,
        cancelled: bool,
    ) -> Result<(), StoreError> {
        let mut transaction = self
            .detached_settlement(call, None, result, &accounting)
            .await?;
        let recorded = finish_accounted_call(
            &mut transaction,
            ReceiptOwner::Detached(call.gateway.as_ref()),
            call.id(),
            result,
            accounting,
            cancelled,
        )
        .await?;
        transaction.commit().await?;
        if matches!(recorded, std::borrow::Cow::Owned(_)) {
            return Err(StoreError::storage());
        }
        Ok(())
    }

    pub(crate) async fn renew_detached_call(&self, call: &DetachedCall) -> Result<(), StoreError> {
        let mut transaction = self.pool.begin().await?;
        verify_detached_permit(&mut transaction, call.id()).await?;
        let renewed = sqlx::query(
            "UPDATE llm_provider_permits SET expires_at=clock_timestamp()+interval '3 minutes'
             WHERE call_id=$1 AND expires_at>clock_timestamp()",
        )
        .bind(call.id())
        .execute(&mut *transaction)
        .await?
        .rows_affected();
        if renewed != 1 {
            return Err(StoreError::LostLease);
        }
        transaction.commit().await?;
        Ok(())
    }
}

async fn start_owned_call(
    connection: &mut Transaction<'_, Postgres>,
    lease: &Lease,
    admission: &CallAdmission<'_>,
    rejected_call: Option<Uuid>,
) -> Result<Uuid, StoreError> {
    let (operation, _) = verify_lease(connection, lease).await?;
    if operation.status != InferenceState::Running
        || operation.deadline_expired(database_now(connection).await?)
    {
        return Err(StoreError::Conflict("The inference no longer admits calls"));
    }
    if operation.request["llm_id"].as_i64() != Some(i64::from(admission.llm_id)) {
        return Err(StoreError::InvalidRequest(
            "Invalid physical inference admission",
        ));
    }
    validate_admission(admission)?;
    let prior_calls: i64 =
        sqlx::query_scalar("SELECT count(*) FROM llm_calls WHERE inference_attempt_id=$1")
            .bind(lease.attempt_id)
            .fetch_one(&mut **connection)
            .await?;
    match (rejected_call, prior_calls) {
        (None, 0) => {}
        (Some(call_id), 1)
            if allows_follow_up(&operation.request)
                && follows_protocol_rejection(connection, lease, admission, call_id).await? => {}
        _ => {
            return Err(StoreError::Conflict(
                "The inference already has a physical call",
            ));
        }
    }
    admit_owned_call(connection, lease, &operation, &operation.request, admission).await
}

fn allows_follow_up(request: &Value) -> bool {
    allows_next_call(request, 1)
}

fn allows_next_call(request: &Value, prior_calls: i64) -> bool {
    request_limit(request).is_none_or(|limit| (prior_calls as u64) < limit)
}

fn request_limit(request: &Value) -> Option<u64> {
    let api_request = request.get("api_request")?.as_object()?;
    match api_request.get("request_limit") {
        None => Some(3),
        Some(Value::Null) => None,
        Some(limit) => Some(limit.as_u64().unwrap_or(0)),
    }
}

async fn admit_owned_call(
    connection: &mut Transaction<'_, Postgres>,
    lease: &Lease,
    operation: &Operation,
    request: &Value,
    admission: &CallAdmission<'_>,
) -> Result<Uuid, StoreError> {
    if operation.request.get("decision_profile_binding").is_some() {
        return Err(StoreError::Conflict(
            "The decision requires its bound physical admission",
        ));
    }
    let authority = operation.authority()?;
    let started_at = if let Some(proof) = admission.codex.filter(|proof| proof.is_native_round()) {
        // The primary round goes through start_native_codex_call_in. An alternate
        // has already proved its predecessor through the ordinary profile/turn path.
        profile_fallback::lock_native_alternate(connection, operation, &authority, admission, proof)
            .await?
    } else {
        if let Some(proof) = admission.codex {
            let authorized = match proof.work_source() {
                Some(WorkSource::Preparation(source)) => {
                    <crate::inference_bindings::Bindings as crate::app::inference::round_requests::RoundSources>::matches_preparation(source, operation.id, &operation.request, &authority, admission)
                }
                Some(WorkSource::Execution(source)) => {
                    operation.request["origin"]["kind"] == "work"
                        && source.matches_journal(operation.id, &authority, admission)
                }
                Some(WorkSource::Gateway(_)) => false,
                None => {
                    authority.authenticated_direct
                        && admission.conversation_round_id.is_none()
                        && operation.request["origin"]["kind"] == "standalone"
                        && admission.work_id.is_none()
                        && admission.work_attempt_id.is_none()
                }
            };
            if !authorized
                || authority.work_gateway.is_some()
                || admission.deep_session_id.is_some()
                || admission.deep_submission_id.is_some()
            {
                return Err(StoreError::InvalidRequest(
                    "Invalid model connection authority",
                ));
            }
        }
        lock_physical_admission(
            connection,
            admission.provider_id,
            admission.llm_id,
            admission.priority,
            authority.requester_user_id,
            admission.conversation_round_id,
            admission.codex,
        )
        .await
        .map_err(StoreError::Admission)?
    };
    // A provider or budget lock can wait. Recheck the deadline and lease once
    // admitted, before the call or permit becomes visible.
    verify_lease(connection, lease).await?;
    if operation.deadline_expired(database_now(connection).await?) {
        return Err(StoreError::Conflict("The inference no longer admits calls"));
    }
    insert_physical_call(
        connection,
        CallOwner::Worker(lease),
        &authority,
        request,
        admission,
        started_at,
        !is_external_responses(request, &authority)
            || is_external_responses_streaming(request, &authority),
    )
    .await
}

fn is_external_responses(request: &Value, authority: &InferenceAuthority) -> bool {
    authority.authenticated_direct
        && request["origin"]["kind"] == "standalone"
        && matches!(
            (
                request["output"]["kind"].as_str(),
                protocol_request(&request["api_request"])
            ),
            (Some("text" | "json"), Some(ExternalProtocol::Responses))
                | (Some("text"), Some(ExternalProtocol::Compact))
        )
}

pub(super) fn is_external_compaction(request: &Value, authority: &InferenceAuthority) -> bool {
    is_external_responses(request, authority)
        && protocol_request(&request["api_request"]) == Some(ExternalProtocol::Compact)
}

pub(super) fn is_external_responses_streaming(
    request: &Value,
    authority: &InferenceAuthority,
) -> bool {
    is_external_responses(request, authority)
        && is_responses_stream_request(&request["api_request"])
}

async fn follows_protocol_rejection(
    connection: &mut PgConnection,
    lease: &Lease,
    admission: &CallAdmission<'_>,
    call_id: Uuid,
) -> Result<bool, StoreError> {
    if !admission.provider_code.is_some_and(|code| crate::app::inference::adapters::CHAT_FALLBACK.contains(&code)) {
        return Ok(false);
    }
    Ok(sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM llm_calls c
           JOIN llm_call_events request ON request.call_id=c.id AND request.sequence=1
           WHERE c.id=$1 AND c.inference_attempt_id=$2 AND c.status='failed'
             AND c.provider_code=$10 AND c.finish_reason=$3
             AND c.llm_id=$4 AND c.requested_model=$5 AND c.agent_run_id=$6
             AND c.purpose=$7 AND c.agent_id IS NOT DISTINCT FROM $8
             AND request.payload->'provider_id'=to_jsonb($9::integer))",
    )
    .bind(call_id)
    .bind(lease.attempt_id)
    .bind(RESPONSES_REJECTED)
    .bind(admission.llm_id)
    .bind(admission.model)
    .bind(admission.run_id)
    .bind(admission.purpose)
    .bind(admission.agent_id)
    .bind(admission.provider_id)
    .bind(admission.provider_code)
    .fetch_one(connection)
    .await?)
}

fn validate_admission(admission: &CallAdmission<'_>) -> Result<(), StoreError> {
    if admission.llm_id < 1
        || admission.provider_id < 1
        || !(0..=2).contains(&admission.priority)
        || admission.model.is_empty()
        || admission.model.chars().count() > 300
        || admission.purpose.is_empty()
        || admission.purpose.chars().count() > 120
        || admission.provider_name.is_empty()
        || admission.provider_name.chars().count() > 200
        || admission
            .provider_code
            .is_some_and(|code| code.chars().count() > 100)
    {
        return Err(StoreError::InvalidRequest(
            "Invalid physical inference admission",
        ));
    }
    Ok(())
}

enum CallOwner<'a> {
    Worker(&'a Lease),
    Standalone,
    // Correlation only. The gateway must not acquire the inference lease.
    Gateway(Option<Uuid>),
    WorkTool(Uuid),
}

async fn insert_physical_call(
    connection: &mut PgConnection,
    owner: CallOwner<'_>,
    authority: &InferenceAuthority,
    request: &Value,
    admission: &CallAdmission<'_>,
    started_at: chrono::DateTime<chrono::Utc>,
    stream: bool,
) -> Result<Uuid, StoreError> {
    let (lease, attempt) = match owner {
        CallOwner::Worker(lease) => (Some(lease), Some(lease.attempt_id)),
        CallOwner::Standalone => (None, None),
        CallOwner::Gateway(attempt) => (None, attempt),
        CallOwner::WorkTool(attempt) => (None, Some(attempt)),
    };
    let call_id = Uuid::new_v4();
    let compact;
    let stored = if let Some(lease) = lease
        && request.get("run_file").is_some()
    {
        let mut projection = super::compact_request(request);
        // Decision fallback may change the actual prompts, independently of
        // the immutable logical input.
        if request["decision_leg"] == "text" {
            projection["alternate_ref"] = super::files::write_blob(
                lease.inference_id,
                &json!({
                    "prompt": request["prompt"], "system_prompt": request["system_prompt"],
                    "history": request["history"],
                }),
            )
            .await?;
        }
        compact = projection;
        &compact
    } else {
        request
    };
    let prompt = stored["prompt"].as_str().unwrap_or("");
    let system_prompt = stored["system_prompt"].as_str().unwrap_or("");
    let request_messages = stored.get("history").cloned().unwrap_or_else(|| json!([]));
    let correlation_ref = trace_field(request, "correlation_ref", 300)?;
    let requested_model = if is_external_responses(request, authority) {
        trace_field(&request["api_request"], "requested_model", 300)?.unwrap_or(admission.model)
    } else {
        admission.model
    };
    let reasoning_effort = trace_field(request, "reasoning_effort", 20)?.or(trace_field(
        &request["parameters"],
        "reasoning_effort",
        20,
    )?);
    sqlx::query(
        "INSERT INTO llm_calls (
            id,inference_attempt_id,deep_session_id,deep_submission_id,work_id,work_attempt_id,
            agent_run_id,conversation_round_id,requester_user_id,user_id,api_token_label,purpose,
            agent_id,llm_id,provider_name,provider_code,requested_model,effective_model,status,stream,
            request_messages,prompt,system_prompt,response_text,reasoning,tool_calls,usage,
            input_tokens,output_tokens,total_tokens,cache_read_tokens,cache_write_tokens,
            reasoning_tokens,started_at,duration,created_at,updated_at,correlation_ref,reasoning_effort,is_subscription,process_run_id
         ) VALUES (
            $1,$2,$3,$4,$5,$6,$7,$8,$9,$9,$10,$11,$12,$13,$14,$15,$24,$16,'running',$23,
            $17,$18,$19,'','','[]','{}',0,0,0,0,0,0,$20,0,$20,$20,$21,$22,(SELECT is_subscription FROM llms WHERE id=$13),$25
         )",
    )
    .bind(call_id).bind(lease.map(|lease| lease.attempt_id)).bind(admission.deep_session_id).bind(admission.deep_submission_id)
    .bind(admission.work_id).bind(admission.work_attempt_id).bind(admission.run_id)
    .bind(admission.conversation_round_id).bind(authority.requester_user_id).bind(authority.api_token_label.as_deref())
    .bind(admission.purpose).bind(admission.agent_id).bind(admission.llm_id).bind(admission.provider_name)
    .bind(admission.provider_code).bind(admission.model).bind(request_messages).bind(prompt).bind(system_prompt).bind(started_at)
    .bind(correlation_ref).bind(reasoning_effort)
    .bind(stream)
    .bind(requested_model)
    .bind(crate::app::inference::process::call_owner(authority))
    .execute(&mut *connection).await?;
    insert_permit(
        connection,
        call_id,
        admission.provider_id,
        admission.priority,
    )
    .await?;
    use crate::app::inference::contracts::{AgentAttempt, Producer};
    // Standalone inference, dispatch and planning never synthesize an agent
    // parent. Only a claimed execution can supply the attempt identity.
    let parent = attempt.and_then(|attempt_id| {
        let executing = match admission.purpose {
            "agent.exec" => admission.work_attempt_id.is_some(),
            _ if matches!(owner, CallOwner::WorkTool(_)) => {
                admission.work_attempt_id == Some(attempt_id)
            }
            "conversation.text" => admission.conversation_round_id.is_some(),
            "conversation.deep" => admission.deep_submission_id.is_some(),
            _ => false,
        };
        executing.then_some(AgentAttempt {
            call_id: admission.run_id,
            attempt_id,
        })
    });
    let payload = json!({
        "kind": "request", "request": stored, "runtime": "rust", "provider_id": admission.provider_id,
        "producer": Producer::LlmCall { call_id, parent },
    });
    append_event(
        connection,
        lease.map(|lease| lease.inference_id),
        call_id,
        0,
        payload,
    )
    .await?;
    notify_llm_call(connection, call_id).await?;
    Ok(call_id)
}

fn response_id(document: &Value) -> Option<&str> {
    document["id"]
        .as_str()
        .filter(|id| !id.is_empty() && !id.contains('\0'))
}

// The full opaque identity lives in the document and wire frames. Only
// llm_calls.upstream_request_id, an optional varchar(300) index, is narrower.
fn upstream_index(id: &str) -> Option<&str> {
    (id.chars().count() <= 300).then_some(id)
}

fn trace_field<'a>(
    request: &'a Value,
    field: &str,
    max_length: usize,
) -> Result<Option<&'a str>, StoreError> {
    let value = &request[field];
    if value.is_null() {
        return Ok(None);
    }
    value
        .as_str()
        .filter(|value| !value.contains('\0') && value.chars().count() <= max_length)
        .map(Some)
        .ok_or(StoreError::InvalidRequest(
            "Invalid physical inference trace field",
        ))
}

async fn record_message(
    connection: &mut PgConnection,
    lease: Option<&Lease>,
    call_id: Uuid,
    message: &AIMessage,
) -> Result<(), StoreError> {
    let last = lock_open_call(connection, lease.map(|lease| lease.attempt_id), call_id).await?;
    let payload = json!({"kind":"message","message":message});
    append_event(
        connection,
        lease.map(|lease| lease.inference_id),
        call_id,
        last,
        payload,
    )
    .await?;
    if !message.content.is_empty() {
        let output = message.message_type == crate::app::inference::contracts::MessageType::Text;
        sqlx::query(
            "UPDATE llm_calls SET first_token_at=COALESCE(first_token_at,clock_timestamp()),
             first_output_at=CASE WHEN $2 THEN COALESCE(first_output_at,clock_timestamp()) ELSE first_output_at END
             WHERE id=$1",
        ).bind(call_id).bind(output).execute(connection).await?;
    }
    Ok(())
}

#[derive(Clone, Copy)]
enum ReceiptOwner<'a> {
    Worker(&'a Lease),
    Detached(Option<&'a gateway::Trace>),
}

async fn finish_owned_call<'a>(
    connection: &mut PgConnection,
    lease: &Lease,
    call_id: Uuid,
    result: &'a AIResult,
    accounting: CallAccounting,
    cancelled: bool,
) -> Result<std::borrow::Cow<'a, AIResult>, StoreError> {
    finish_accounted_call(
        connection, ReceiptOwner::Worker(lease), call_id, result, accounting, cancelled,
    )
    .await
}

/// A storage failure before publishing a candidate must not discard the
/// observed charge. Return a failure to the driver after recording its cost.
async fn finish_accounted_call<'a>(
    connection: &mut PgConnection,
    owner: ReceiptOwner<'_>,
    call_id: Uuid,
    result: &'a AIResult,
    accounting: CallAccounting,
    cancelled: bool,
) -> Result<std::borrow::Cow<'a, AIResult>, StoreError> {
    use crate::app::inference::contracts::InferenceError;
    use crate::app::inference::model_admission::AdmissionError;
    use std::borrow::Cow;

    match record_receipt(
        connection,
        owner,
        call_id,
        result,
        accounting.clone(),
        cancelled,
    )
    .await
    {
        Ok(()) => Ok(Cow::Borrowed(result)),
        Err(StoreError::Admission(AdmissionError::Inference(InferenceError::Storage))) => {
            let mut failed = AIResult::from_prompts(String::new(), String::new());
            failed.fail(InferenceError::Storage);
            failed.cost = result.cost;
            failed.usage = result.usage;
            failed.execution_time = result.execution_time;
            record_receipt(
                connection,
                owner,
                call_id,
                &failed,
                accounting,
                cancelled,
            )
            .await?;
            Ok(Cow::Owned(failed))
        }
        Err(error) => Err(error),
    }
}

async fn finish_call_in(
    connection: &mut PgConnection,
    lease: Option<&Lease>,
    call_id: Uuid,
    result: &AIResult,
    accounting: CallAccounting,
    cancelled: bool,
) -> Result<(), StoreError> {
    let owner = lease.map_or(ReceiptOwner::Detached(None), ReceiptOwner::Worker);
    record_receipt(connection, owner, call_id, result, accounting, cancelled).await
}

async fn record_receipt(
    connection: &mut PgConnection,
    owner: ReceiptOwner<'_>,
    call_id: Uuid,
    result: &AIResult,
    accounting: CallAccounting,
    cancelled: bool,
) -> Result<(), StoreError> {
    if !accounting.cost.is_finite()
        || accounting.cost < 0.0
        || !accounting.inference_cost.is_finite()
        || accounting.inference_cost < 0.0
    {
        return Err(StoreError::InvalidRequest(
            "Invalid physical inference cost",
        ));
    }
    let (lease, gateway) = match owner {
        ReceiptOwner::Worker(lease) => (Some(lease), None),
        ReceiptOwner::Detached(trace) => (None, trace),
    };
    let last = lock_open_call(connection, lease.map(|lease| lease.attempt_id), call_id).await?;
    let run = if let Some(lease) = lease {
        sqlx::query_scalar::<_, bool>("SELECT request ? 'run_file' FROM llm_inferences WHERE id=$1")
            .bind(lease.inference_id)
            .fetch_one(&mut *connection)
            .await?
            .then_some(lease.inference_id)
    } else {
        gateway.map(|trace| trace.run)
    };
    let compact = run.is_some();
    let mut payload = result_payload(result)?;
    payload["cost"] = json!(accounting.cost);
    payload["usage"]["cost"] = json!(accounting.cost);
    payload["usage"]["requests"] = json!(1);
    payload["metadata"]["llm_call_id"] = json!(call_id);
    if let Some(run) = run {
        payload = content::compact_result(run, payload).await?;
    }
    let usage = &result.usage;
    let input = tokens(usage.input_tokens)?;
    let output = tokens(usage.output_tokens)?;
    let total = tokens(usage.input_tokens.saturating_add(usage.output_tokens))?;
    let mut stored_usage = serde_json::to_value(usage)
        .map_err(|_| StoreError::InvalidRequest("Invalid physical inference usage"))?;
    if let Some(evidence) = accounting.cost_evidence {
        stored_usage["_galaris_cost"] = evidence;
    }
    let reasoning = if compact {
        String::new()
    } else {
        result
            .messages
            .iter()
            .filter(|message| message.tool_name.as_deref() == Some("thinking"))
            .map(|message| message.content.as_str())
            .collect::<Vec<_>>()
            .join("\n")
    };
    let finish_reason = accounting
        .finish_reason
        .map(|reason| reason.chars().take(100).collect::<String>());
    let error = if compact {
        (!result.success).then(|| {
            payload["metadata"]["error_code"]
                .as_str()
                .unwrap_or("provider")
        })
    } else {
        payload["metadata"]["error"].as_str()
    };
    let first_output = match gateway {
        Some(trace) => trace.first_output.get().copied(),
        None => result
            .metadata
            .get("first_output_at")
            .and_then(Value::as_str)
            .and_then(|at| at.parse::<chrono::DateTime<chrono::Utc>>().ok()),
    };
    let status = if result.success {
        "completed"
    } else if cancelled {
        "cancelled"
    } else {
        "failed"
    };
    sqlx::query(
        "UPDATE llm_calls SET status=$2,response_text=$3,reasoning=$4,usage=usage || $5,input_tokens=$6,
         output_tokens=$7,total_tokens=$8,cache_read_tokens=$9,cache_write_tokens=$10,reasoning_tokens=$11,
         cost=$12,inference_cost=$13,cost_estimated=$14,is_subscription=$15,finish_reason=$16,error=$17,
         upstream_request_id=COALESCE(upstream_request_id,$19),
         first_token_at=COALESCE(first_token_at,$18),first_output_at=COALESCE(first_output_at,$18),
         completed_at=clock_timestamp(),duration=GREATEST(0,EXTRACT(EPOCH FROM clock_timestamp()-started_at)),
         updated_at=clock_timestamp() WHERE id=$1",
    )
    .bind(call_id).bind(status).bind(if compact { "" } else { result.result.as_str() })
    .bind(reasoning).bind(stored_usage).bind(input).bind(output).bind(total)
    .bind(tokens(usage.cache_read_tokens)?).bind(tokens(usage.cache_write_tokens)?)
    .bind(tokens(usage.reasoning_tokens)?).bind(accounting.cost).bind(accounting.inference_cost)
    .bind(accounting.cost_estimated).bind(accounting.is_subscription).bind(finish_reason).bind(error).bind(first_output)
    .bind(accounting.upstream_request_id)
    .execute(&mut *connection).await?;
    append_event(
        connection,
        lease.map(|lease| lease.inference_id),
        call_id,
        last,
        json!({"kind":"result","result":payload}),
    )
    .await?;
    release_permit(connection, call_id).await?;
    if status == "failed" && crate::app::incident::reportable(&result.metadata) {
        incident::capture_failure(connection, call_id).await;
    }
    notify_llm_call(connection, call_id).await?;
    Ok(())
}

async fn lock_open_call(
    connection: &mut PgConnection,
    attempt_id: Option<Uuid>,
    call_id: Uuid,
) -> Result<i32, StoreError> {
    let status: String = sqlx::query_scalar(
        "SELECT status FROM llm_calls WHERE id=$1 AND inference_attempt_id IS NOT DISTINCT FROM $2 FOR UPDATE",
    ).bind(call_id).bind(attempt_id).fetch_optional(&mut *connection).await?.ok_or(StoreError::LostLease)?;
    if status != "running" {
        return Err(StoreError::LostLease);
    }
    let (sequence, kind) = last_event(connection, call_id)
        .await?
        .ok_or(StoreError::NotFound)?;
    if kind == "result" {
        return Err(StoreError::LostLease);
    }
    Ok(sequence)
}

async fn verify_detached_permit(
    connection: &mut PgConnection,
    call_id: Uuid,
) -> Result<(), StoreError> {
    lock_open_call(connection, None, call_id).await?;
    let active: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM llm_provider_permits WHERE call_id=$1 AND expires_at>clock_timestamp())",
    ).bind(call_id).fetch_one(connection).await?;
    if !active {
        return Err(StoreError::LostLease);
    }
    Ok(())
}

async fn last_event(
    connection: &mut PgConnection,
    call_id: Uuid,
) -> Result<Option<(i32, String)>, StoreError> {
    Ok(sqlx::query_as(
        "SELECT sequence,payload->>'kind' FROM llm_call_events WHERE call_id=$1 ORDER BY sequence DESC LIMIT 1",
    ).bind(call_id).fetch_optional(connection).await?)
}

async fn append_event(
    connection: &mut PgConnection,
    inference_id: Option<Uuid>,
    call_id: Uuid,
    last: i32,
    mut payload: Value,
) -> Result<(), StoreError> {
    let sequence = last.checked_add(1).ok_or(StoreError::InvalidRequest(
        "Inference call journal is too large",
    ))?;
    let inference_sequence = if let Some(id) = inference_id {
        Some(next_event_sequence(connection, id).await?)
    } else {
        None
    };
    payload["schema_version"] = json!("galaris.inference-event/v1");
    payload["sequence"] = json!(sequence);
    payload["call_id"] = json!(call_id);
    // Reuse the frozen producer through cancellation and recovery. Historical
    // request events without a producer retain their original wire contract.
    // Preserve the UUID notice for execution readers. A new detached call
    // can bring the next lease deadline forward but has no inference reader.
    sqlx::query(
        "WITH added AS (
         INSERT INTO llm_call_events(id,call_id,sequence,inference_id,inference_sequence,payload,created_at)
         VALUES($1,$2,$3,$4,$5,
           CASE WHEN $3=1 THEN $6::jsonb ELSE $6::jsonb || COALESCE((
             SELECT jsonb_build_object('producer',payload->'producer') FROM llm_call_events
             WHERE call_id=$2 AND sequence=1 AND payload ? 'producer'
           ),'{}'::jsonb) END,clock_timestamp())
         RETURNING inference_id,sequence
         )
         SELECT pg_notify($7,coalesce(inference_id::text,'lease')) FROM added
         WHERE inference_id IS NOT NULL OR sequence=1",
    ).bind(Uuid::new_v4()).bind(call_id).bind(sequence).bind(inference_id).bind(inference_sequence)
        .bind(payload).bind(super::CHANGES_CHANNEL).execute(connection).await?;
    Ok(())
}

pub(super) async fn close_abandoned(
    connection: &mut PgConnection,
    inference_id: Uuid,
    attempt_id: Uuid,
    attempt_result: &Value,
) -> Result<(), StoreError> {
    let calls: Vec<(Uuid, String, String)> = sqlx::query_as(
        "SELECT id,prompt,system_prompt FROM llm_calls WHERE inference_attempt_id=$1
         AND status='running' ORDER BY id FOR UPDATE",
    )
    .bind(attempt_id)
    .fetch_all(&mut *connection)
    .await?;
    let error = attempt_result["metadata"]["error"]
        .as_str()
        .unwrap_or("Inference interrupted");
    for (id, prompt, system_prompt) in calls {
        close_physical_call(
            connection,
            Some(inference_id),
            id,
            &prompt,
            &system_prompt,
            error,
            attempt_result["metadata"]["problem_code"] == "storage",
        )
        .await?;
    }
    Ok(())
}

pub(super) async fn recover_detached(pool: &PgPool, ids: Vec<Uuid>) -> Result<usize, StoreError> {
    let mut recovered = 0;
    for id in ids {
        let mut transaction = pool.begin().await?;
        let call: Option<(String, String)> = sqlx::query_as(
            "SELECT prompt,system_prompt FROM llm_calls WHERE id=$1 AND status='running' FOR UPDATE",
        ).bind(id).fetch_optional(&mut *transaction).await?;
        let Some((prompt, system_prompt)) = call else {
            continue;
        };
        let expired: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM llm_provider_permits WHERE call_id=$1 AND expires_at<=clock_timestamp())",
        ).bind(id).fetch_one(&mut *transaction).await?;
        if !expired {
            continue;
        }
        close_physical_call(
            &mut transaction,
            None,
            id,
            &prompt,
            &system_prompt,
            "The provider call lease expired",
            false,
        )
        .await?;
        transaction.commit().await?;
        recovered += 1;
    }
    Ok(recovered)
}

/// Only the autonomous worker runs this sweep. The sequence-zero request
/// identifies a Python trace. Never infer ownership from a missing Rust marker.
pub(super) async fn recover_legacy_direct(pool: &PgPool) -> Result<usize, StoreError> {
    let mut tx = pool.begin().await?;
    let Some(timeout) = crate::app::inference::call_reconciliation::idle_limit(&mut tx).await? else {
        return Ok(0);
    };
    let calls: Vec<(Uuid, String, String)> = sqlx::query_as(
        "WITH cutoff AS (SELECT now() - make_interval(secs => $1::integer) AS at)
         SELECT c.id,c.prompt,c.system_prompt FROM llm_calls c CROSS JOIN cutoff
         JOIN llm_call_events r ON r.call_id=c.id AND r.sequence=0
         WHERE c.status='running' AND c.deleted_at IS NULL AND c.completed_at IS NULL
           AND c.inference_attempt_id IS NULL AND c.agent_run_id IS NULL AND c.agent_id IS NULL
           AND c.requester_user_id IS NOT NULL AND c.correlation_ref IS NULL
           AND c.work_id IS NULL AND c.work_attempt_id IS NULL AND c.process_run_id IS NULL
           AND c.conversation_round_id IS NULL AND c.media_generation_id IS NULL
           AND c.deep_session_id IS NULL AND c.deep_submission_id IS NULL
           AND c.updated_at<=cutoff.at AND c.started_at<=cutoff.at
           AND r.payload->>'kind'='request' AND NOT (r.payload ? 'runtime')
           AND NOT EXISTS (SELECT 1 FROM llm_call_events e WHERE e.call_id=c.id AND
              (e.inference_id IS NOT NULL OR e.created_at>cutoff.at OR e.payload->>'kind'='result'))
           AND NOT EXISTS (SELECT 1 FROM llm_provider_permits p WHERE p.call_id=c.id AND p.expires_at>now())
         ORDER BY c.updated_at,c.id LIMIT 100 FOR UPDATE OF c SKIP LOCKED",
    )
    .bind(timeout)
    .fetch_all(&mut *tx)
    .await?;
    let mut recovered = 0;
    for (id, prompt, system_prompt) in calls {
        // A provider can renew independently of the call row. Lock the
        // permit and recheck after any concurrent renewal has committed.
        let live: Option<bool> = sqlx::query_scalar(
            "SELECT expires_at>clock_timestamp() FROM llm_provider_permits WHERE call_id=$1 FOR UPDATE",
        ).bind(id).fetch_optional(&mut *tx).await?;
        if live == Some(true) {
            continue;
        }
        close_physical_call(
            &mut tx,
            None,
            id,
            &prompt,
            &system_prompt,
            "The previous runtime left this direct provider call inactive",
            false,
        )
        .await?;
        recovered += 1;
    }
    tx.commit().await?;
    Ok(recovered)
}

async fn close_physical_call(
    connection: &mut PgConnection,
    inference_id: Option<Uuid>,
    id: Uuid,
    prompt: &str,
    system_prompt: &str,
    error: &str,
    storage_unavailable: bool,
) -> Result<(), StoreError> {
    let mut public_error = error;
    if let Some((last, kind)) = last_event(connection, id).await?
        && kind != "result"
    {
        let mut result = partial_result(
            &json!({"prompt":prompt,"system_prompt":system_prompt}),
            error,
        );
        let (cost, usage, _) = summarize_usage(connection, None, &[id]).await?;
        result["cost"] = json!(cost);
        result["usage"] = usage;
        result["metadata"]["llm_call_id"] = json!(id);
        let attempt = if let Some(run) = inference_id {
            sqlx::query_scalar::<_, Uuid>(
                "SELECT a.id FROM llm_calls c
                 JOIN llm_inference_attempts a ON a.id=c.inference_attempt_id
                 JOIN llm_inferences i ON i.id=a.inference_id
                 JOIN llm_call_events r ON r.call_id=c.id AND r.inference_id=i.id AND r.sequence=1
                 WHERE c.id=$1 AND i.id=$2 AND i.request ? 'run_file'",
            )
            .bind(id)
            .bind(run)
            .fetch_optional(&mut *connection)
            .await?
        } else {
            None
        };
        if let (Some(run), Some(attempt)) = (inference_id, attempt) {
            let partial = if storage_unavailable {
                Err(StoreError::storage())
            } else {
                match super::execution::boundary(connection,run,attempt).await {
                    Ok(end)=>content::partial_through(run,attempt,end,|call|call==id).await,
                    Err(error)=>Err(error),
                }
            };
            let missing = partial.is_err();
            if let Ok(messages) = partial {
                set_partial_messages(&mut result, messages);
            }
            result = content::receipt(result);
            // Closing an expired owner cannot depend on the private volume
            // accepting further writes. Keep its observed charges either way.
            public_error = if missing || content::freeze_content(run, &mut result).await.is_err() {
                result["result"] = json!("");
                "storage"
            } else {
                "outcome_unknown"
            };
            result["metadata"]["error_code"] = json!(public_error);
        } else {
            let messages: Vec<Value> = sqlx::query_scalar(
                "SELECT payload->'message' FROM llm_call_events WHERE call_id=$1 AND payload->>'kind'='message'
                 ORDER BY sequence",
            ).bind(id).fetch_all(&mut *connection).await?;
            set_partial_messages(&mut result, messages);
        }
        append_event(
            connection,
            inference_id,
            id,
            last,
            json!({"kind":"result","result":result}),
        )
        .await?;
    }
    sqlx::query(
        "UPDATE llm_calls SET status='cancelled',error=$2,completed_at=clock_timestamp(),
         duration=GREATEST(0,EXTRACT(EPOCH FROM clock_timestamp()-started_at)),updated_at=clock_timestamp()
         WHERE id=$1",
    ).bind(id).bind(public_error).execute(&mut *connection).await?;
    release_permit(connection, id).await?;
    notify_llm_call(connection, id).await?;
    Ok(())
}

pub(super) async fn restore_partial(
    connection: &mut PgConnection,
    attempt_id: Uuid,
    result: &mut Value,
) -> Result<(), StoreError> {
    if let Some((run, calls)) = sqlx::query_as::<_, (Uuid, Vec<Uuid>)>(
        "SELECT i.id, ARRAY(
             SELECT c.id FROM llm_calls c
             WHERE c.inference_attempt_id=a.id
               AND c.finish_reason IS DISTINCT FROM 'manual_call_recovery'
               AND c.id=COALESCE((
                   SELECT f.id FROM llm_calls f
                   JOIN llm_call_events r ON r.call_id=f.id AND r.sequence=1
                   WHERE f.inference_attempt_id=a.id
                     AND r.payload#>>'{request,profile_fallback_from_call}' IS NOT NULL
                   ORDER BY r.inference_sequence DESC LIMIT 1
               ),c.id))
         FROM llm_inference_attempts a JOIN llm_inferences i ON i.id=a.inference_id
         WHERE a.id=$1 AND i.request ? 'run_file'",
    )
    .bind(attempt_id)
    .fetch_optional(&mut *connection)
    .await?
    {
        let end=super::execution::boundary(connection,run,attempt_id).await?;
        let messages = content::partial_through(run, attempt_id, end, |id| calls.contains(&id)).await?;
        set_partial_messages(result, messages);
        return Ok(());
    }
    let messages: Vec<Value> = sqlx::query_scalar(
        "WITH selected_alternate AS (
             SELECT c.id FROM llm_calls c
             JOIN llm_call_events request ON request.call_id=c.id AND request.sequence=1
             WHERE c.inference_attempt_id=$1
               AND request.payload#>>'{request,profile_fallback_from_call}' IS NOT NULL
             ORDER BY request.inference_sequence DESC LIMIT 1
         )
         SELECT e.payload->'message' FROM llm_call_events e JOIN llm_calls c ON c.id=e.call_id
         WHERE c.inference_attempt_id=$1 AND e.payload->>'kind'='message'
           AND c.finish_reason IS DISTINCT FROM 'manual_call_recovery'
           AND c.id=COALESCE((SELECT id FROM selected_alternate), c.id)
         ORDER BY e.inference_sequence",
    )
    .bind(attempt_id)
    .fetch_all(connection)
    .await?;
    set_partial_messages(result, messages);
    Ok(())
}

fn set_partial_messages(result: &mut Value, messages: Vec<Value>) {
    // Imported journals can contain fields that are opaque to the Rust projection.
    // Work on the JSON blocks so terminal recovery retains that information.
    let mut trace: Vec<Value> = Vec::new();
    let mut positions = std::collections::BTreeMap::new();
    let mut tools = Vec::new();
    for message in messages {
        let stream = message["stream_id"].as_str().filter(|id| !id.is_empty());
        let position = stream
            .and_then(|id| positions.get(id).copied())
            .or_else(|| {
                (stream.is_none()
                    && message["type"] == "text"
                    && trace
                        .last()
                        .is_some_and(|last| last["type"] == "text" && last["stream_id"].is_null()))
                .then(|| trace.len() - 1)
            });
        if let Some(position) = position {
            let existing = &mut trace[position];
            if existing["type"] != message["type"] {
                continue;
            }
            if message["stream_mode"] == "snapshot" {
                *existing = message;
            } else {
                let mut content = existing["content"].as_str().unwrap_or("").to_owned();
                content.push_str(message["content"].as_str().unwrap_or(""));
                existing["content"] = json!(content);
                if message["success"] == false {
                    existing["success"] = json!(false);
                }
                if !message["stream_complete"].is_null() {
                    existing["stream_complete"] = message["stream_complete"].clone();
                }
                for key in ["cost", "execution_time"] {
                    existing[key] = json!(
                        existing[key].as_f64().unwrap_or(0.0)
                            + message[key].as_f64().unwrap_or(0.0)
                    );
                }
            }
        } else {
            if let Some(id) = stream {
                positions.insert(id.to_owned(), trace.len());
            }
            if let Some(name) = message["tool_name"].as_str() {
                tools.push(name.to_owned());
            }
            trace.push(message);
        }
    }
    result["result"] = json!(
        trace
            .iter()
            .filter(|message| message["type"] == "text")
            .filter_map(|message| message["content"].as_str())
            .collect::<String>()
    );
    result["tools_used"] = json!(tools);
    result["messages"] = json!(trace);
}

pub(super) async fn aggregate_usage(
    connection: &mut PgConnection,
    attempt_id: Uuid,
    result: &mut Value,
) -> Result<(), StoreError> {
    project_usage(connection, Some(attempt_id), &[], result).await
}

/// Recompute a domain result across resumed attempts. Select the same
/// physical calls once, even when a previous projection was already folded.
pub(crate) async fn account_run_calls(
    connection: &mut PgConnection,
    calls: &[Uuid],
    result: &mut Value,
) -> Result<(), StoreError> {
    if calls.is_empty() {
        return Ok(());
    }
    project_usage(connection, None, calls, result).await
}

async fn project_usage(
    connection: &mut PgConnection,
    attempt_id: Option<Uuid>,
    calls: &[Uuid],
    result: &mut Value,
) -> Result<(), StoreError> {
    let (cost, usage, ids) = summarize_usage(connection, attempt_id, calls).await?;
    let tool_calls = result["usage"]["tool_calls"].as_u64().unwrap_or(0);
    result["cost"] = json!(cost);
    result["usage"] = usage;
    result["usage"]["tool_calls"] = json!(tool_calls);
    result["metadata"]["llm_call_ids"] = json!(ids);
    Ok(())
}

/// Read committed accounting of physical calls selected by the source domain.
pub(crate) async fn usage_for_calls(
    connection: &mut PgConnection,
    call_ids: &[Uuid],
) -> Result<(f64, Usage), StoreError> {
    let (cost, usage, _) = summarize_usage(connection, None, call_ids).await?;
    let usage = serde_json::from_value(usage)
        .map_err(|_| StoreError::InvalidRequest("Invalid stored inference usage"))?;
    Ok((cost, usage))
}

async fn summarize_usage(
    connection: &mut PgConnection,
    attempt_id: Option<Uuid>,
    call_ids: &[Uuid],
) -> Result<(f64, Value, Vec<Uuid>), StoreError> {
    Ok(sqlx::query_as(
        "SELECT COALESCE(SUM(cost),0)::double precision,
                 jsonb_build_object('input_tokens',COALESCE(SUM(input_tokens),0),
                   'output_tokens',COALESCE(SUM(output_tokens),0),
                   'cache_read_tokens',COALESCE(SUM(cache_read_tokens),0),
                   'cache_write_tokens',COALESCE(SUM(cache_write_tokens),0),
                   'reasoning_tokens',COALESCE(SUM(reasoning_tokens),0),
                   'requests',COUNT(*),'cost',COALESCE(SUM(cost),0),
                   'token_quality',(ARRAY['unknown','partial','estimated','exact'])[
                     COALESCE(MIN(CASE usage->>'token_quality' WHEN 'exact' THEN 4 WHEN 'estimated' THEN 3
                       WHEN 'partial' THEN 2 WHEN 'unknown' THEN 1 ELSE
                         CASE WHEN usage='{}'::jsonb OR usage ? 'context_warning' THEN 1 ELSE 4 END END),1)],
                   'cost_quality',(ARRAY['unknown','partial','estimated','exact'])[
                     COALESCE(MIN(CASE WHEN is_subscription OR NOT cost_estimated THEN 4
                       WHEN usage->>'cost_quality'='partial' THEN 2
                       WHEN usage->>'cost_quality'='estimated' OR inference_cost>0 THEN 3 ELSE 1 END),1)]),
                 COALESCE(array_agg(id ORDER BY started_at,id),ARRAY[]::uuid[])
         FROM llm_calls WHERE inference_attempt_id=$1 OR id=ANY($2)",
    ).bind(attempt_id).bind(call_ids).fetch_one(connection).await?)
}

fn tokens(value: u64) -> Result<i32, StoreError> {
    i32::try_from(value)
        .map_err(|_| StoreError::InvalidRequest("Physical token count exceeds the supported range"))
}
