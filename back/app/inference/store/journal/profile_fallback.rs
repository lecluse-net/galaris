use crate::app::inference::contracts::InferenceRequest;
use serde_json::{Map, Value, json};
use sqlx::{Postgres, Transaction};
use uuid::Uuid;

use crate::app::{inference::model_admission::lock_connection_denial, llm::profile_selection::FallbackModel};

use super::{
    AIResult, CallAccounting, CallAdmission, InferenceAuthority, InferenceState, InferenceStore,
    Lease, Operation, StoreError, admit_owned_call, allows_follow_up, allows_next_call,
    database_now, finish_call_in, lock_open_call, result_payload, set_partial_messages,
    validate_admission, verify_lease,
};

impl FallbackModel {
    pub(crate) fn apply_to(&self, request: &mut InferenceRequest) {
        request.llm_id = self.llm_id;
        self.apply_parameters(&mut request.parameters.additional);
    }

    pub(crate) fn apply_parameters(&self, settings: &mut Map<String, Value>) {
        for key in [
            "reasoning_effort",
            "openai_reasoning_effort",
            "openai_store",
            "openai_reasoning_context",
            "openai_send_reasoning_ids",
            "openai_reasoning_summary",
            "openai_previous_response_id",
        ] {
            settings.remove(key);
        }
        if let Some(effort) = &self.reasoning_effort {
            settings.insert("reasoning_effort".into(), Value::String(effort.clone()));
        }
    }
}

const PROFILE_FAILURE: &str = "profile_fallback_eligible";

/// Classification from the provider transport, never from a caller or an error string.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ProfileFallbackReason {
    Transport,
    Authentication,
    Unavailable,
    Quota,
    Http(u16),
    StreamTransport,
    StreamOverload,
}

impl ProfileFallbackReason {
    pub(crate) fn from_http(status: u16) -> Option<Self> {
        matches!(
            status,
            401 | 402 | 403 | 404 | 408 | 429 | 500 | 502 | 503 | 504 | 529
        )
        .then_some(Self::Http(status))
    }

    pub(crate) fn is_quota(self) -> bool {
        matches!(self, Self::Quota | Self::Http(402 | 429))
    }

    pub(crate) fn audit_reason(self) -> Option<String> {
        let reason = match self {
            Self::Transport => "provider transport failed",
            Self::Authentication => "provider authentication failed",
            Self::Unavailable => "provider unavailable",
            Self::Quota => "provider quota exhausted",
            Self::StreamTransport => "provider stream transport failed",
            Self::StreamOverload => "provider reported overload during streaming",
            Self::Http(status) => {
                Self::from_http(status)?;
                return Some(format!("provider returned HTTP {status}"));
            }
        };
        Some(reason.to_owned())
    }

    fn allows_partial_text(self) -> bool {
        matches!(self, Self::StreamTransport | Self::StreamOverload)
    }
}

struct ProfileRoute<'a> {
    agent_id: i32,
    primary_llm_id: i32,
    requester_id: i32,
    run_id: Uuid,
    conversation_round_id: Option<Uuid>,
    work_id: Option<Uuid>,
    work_attempt_id: Option<Uuid>,
    purpose: &'a str,
    secondary: &'a FallbackModel,
}

impl<'a> ProfileRoute<'a> {
    fn frozen(operation: &'a Operation, authority: &'a InferenceAuthority) -> Option<Self> {
        let request = &operation.request;
        if request.pointer("/api_request/allow_profile_fallback") == Some(&Value::Bool(false))
            || authority.manual_driver
        {
            return None;
        }
        let agent_id = positive_id(&request["agent_id"])?;
        let primary_llm_id = positive_id(&request["llm_id"])?;
        let requester_id = authority.requester_user_id?;
        let run_id: Uuid = request["run_id"].as_str()?.parse().ok()?;
        let purpose = request["purpose"].as_str()?;
        let mut work_id = None;
        let mut work_attempt_id = None;
        let conversation_round_id = match request.pointer("/origin/kind")?.as_str()? {
            "work" => {
                let proof = authority.native_work_claim()?;
                let claim = &proof["claim"];
                let work = request.pointer("/origin/work_id")?.as_str()?.parse().ok()?;
                let attempt = request
                    .pointer("/origin/attempt_id")?
                    .as_str()?
                    .parse()
                    .ok()?;
                if proof["inference_id"] != json!(operation.id)
                    || claim["work_id"] != json!(work)
                    || claim["attempt_id"] != json!(attempt)
                    || claim["run_id"] != json!(run_id)
                    || claim["agent_id"] != agent_id
                    || claim["model_id"] != primary_llm_id
                    || request.get("decision_profile_binding").is_some()
                {
                    return None;
                }
                work_id = Some(work);
                work_attempt_id = Some(attempt);
                None
            }
            "standalone" if authority.authenticated_direct && authority.origin_claim.is_none() => {
                None
            }
            "conversation" => {
                let claim = if purpose == "conversation.text" && is_text_request(request) {
                    authority.native_chat_claim()?
                } else if (crate::app::inference::source_requests::sources().preparation_operation)(
                    operation.id,
                    request,
                    authority,
                ) {
                    authority.native_objective_claim()?
                } else {
                    return None;
                };
                let round_id: Uuid = request
                    .pointer("/origin/round_id")?
                    .as_str()?
                    .parse()
                    .ok()?;
                let claimed_round: Uuid = claim["round_id"].as_str()?.parse().ok()?;
                let claimed_attempt: Uuid = claim["attempt_id"].as_str()?.parse().ok()?;
                if claimed_round != round_id
                    || run_id != round_id
                    || claimed_attempt != operation.id
                    || positive_id(&claim["agent_id"])? != agent_id
                    || positive_id(&claim["model_id"])? != primary_llm_id
                {
                    return None;
                }
                Some(round_id)
            }
            _ => return None,
        };
        let secondary = authority.profile_fallback.as_ref()?;
        if purpose.starts_with("lab.") || secondary.llm_id == primary_llm_id {
            return None;
        }
        Some(Self {
            agent_id,
            primary_llm_id,
            requester_id,
            run_id,
            conversation_round_id,
            work_id,
            work_attempt_id,
            purpose,
            secondary,
        })
    }

    fn admits(&self, admission: &CallAdmission<'_>) -> bool {
        admission.llm_id == self.secondary.llm_id
            && admission.run_id == self.run_id
            && admission.purpose == self.purpose
            && admission.agent_id == Some(self.agent_id)
            && admission.work_id == self.work_id
            && admission.work_attempt_id == self.work_attempt_id
            && admission.conversation_round_id == self.conversation_round_id
            && admission.deep_session_id.is_none()
            && admission.deep_submission_id.is_none()
    }

    fn request(&self, original: &Value) -> Result<Value, StoreError> {
        let mut request = original.clone();
        request["llm_id"] = json!(self.secondary.llm_id);
        request["reasoning_effort"] = json!(self.secondary.reasoning_effort);
        let parameters =
            request["parameters"]
                .as_object_mut()
                .ok_or(StoreError::InvalidRequest(
                    "Invalid frozen inference parameters",
                ))?;
        self.secondary.apply_parameters(parameters);
        if let Some(api) = request["api_request"].as_object_mut() {
            api.insert("llm_id".into(), json!(self.secondary.llm_id));
            api.insert(
                "reasoning_effort".into(),
                json!(self.secondary.reasoning_effort),
            );
        }
        Ok(request)
    }
}

/// Opening a personal connection on the secondary route still requires
/// the exact original native round and its live owner in this transaction.
pub(super) async fn lock_native_alternate(
    transaction: &mut Transaction<'_, Postgres>,
    operation: &Operation,
    authority: &InferenceAuthority,
    admission: &CallAdmission<'_>,
    proof: &super::CodexAdmission,
) -> Result<chrono::DateTime<chrono::Utc>, StoreError> {
    let route = ProfileRoute::frozen(operation, authority)
        .filter(|route| route.admits(admission) && route.conversation_round_id.is_some())
        .ok_or(StoreError::Conflict("No frozen native alternate"))?;
    let mut request = serde_json::from_value(operation.request.clone())
        .map_err(|_| StoreError::InvalidRequest("Invalid native request"))?;
    route.secondary.apply_to(&mut request);
    if admission.provider_code != Some(crate::modules::SUBSCRIPTION.code)
        || admission.priority != 1
        || !proof.native_round_source().is_some_and(|source| {
            <crate::inference_bindings::Bindings as crate::app::inference::round_requests::RoundSources>::matches_journal(source, operation.id, authority, admission.agent_id, &request)
        })
    {
        return Err(StoreError::Conflict("Invalid native alternate source"));
    }
    crate::app::inference::model_admission::lock_native_codex_physical_admission(
        transaction,
        &request,
        admission.provider_id,
        admission.priority,
        proof,
    )
    .await
    .map_err(StoreError::Admission)
}

impl InferenceStore {
    /// Close a failed primary and maintain its separate charge and terminal
    /// receipt. The worker may settle normally when a secondary is unavailable.
    pub(crate) async fn settle_profile_rejection(
        &self,
        lease: &Lease,
        call_id: Uuid,
        result: &AIResult,
        mut accounting: CallAccounting,
        reason: ProfileFallbackReason,
    ) -> Result<bool, StoreError> {
        let Some(audit_reason) = reason.audit_reason() else {
            return Ok(false);
        };
        if result.success || result.structured_output.is_some() {
            return Ok(false);
        }
        let mut transaction = self.pool.begin().await?;
        let (operation, _) = verify_lease(&mut transaction, lease).await?;
        let authority = operation.authority()?;
        let Some(route) = ProfileRoute::frozen(&operation, &authority) else {
            return Ok(false);
        };
        if operation.status != InferenceState::Running
            || operation.deadline_expired(database_now(&mut transaction).await?)
            || !allows_profile_fallback(&operation.request)
        {
            return Ok(false);
        }
        let eligible: bool = sqlx::query_scalar(
            "SELECT count(*) FILTER(WHERE id=$2)=1 AND COALESCE(bool_and(COALESCE(
                 (id=$2 OR ($9 AND (conversation_round_id IS NOT NULL OR work_id IS NOT NULL)
                            AND status='completed' AND finish_reason='tool_calls'))
                 AND llm_id=$3 AND agent_id=$4 AND agent_run_id=$5 AND purpose=$6
                 AND requester_user_id=$7 AND fallback_profile_id IS NULL
                 AND work_id IS NOT DISTINCT FROM $10 AND work_attempt_id IS NOT DISTINCT FROM $11
                 AND conversation_round_id IS NOT DISTINCT FROM $8 AND deep_session_id IS NULL
                 AND deep_submission_id IS NULL
             ,false)),false) FROM llm_calls WHERE inference_attempt_id=$1",
        )
        .bind(lease.attempt_id)
        .bind(call_id)
        .bind(route.primary_llm_id)
        .bind(route.agent_id)
        .bind(route.run_id)
        .bind(route.purpose)
        .bind(route.requester_id)
        .bind(route.conversation_round_id)
        .bind(reason.is_quota())
        .bind(route.work_id)
        .bind(route.work_attempt_id)
        .fetch_one(&mut *transaction)
        .await?;
        if !eligible {
            return Ok(false);
        }
        let mut rejected = result.clone();
        let last = lock_open_call(&mut transaction, Some(lease.attempt_id), call_id).await?;
        let partial = if operation.request.get("run_file").is_some() {
            // The public text stream deliberately omits tool frames. Their
            // absence there is not proof that the provider proposed no tool.
            if result.messages.iter().any(|message| {
                message.tool_arguments.is_some()
                    || message.tool_result.is_some()
                    || message.tool_call_external_id.is_some()
            }) {
                return Ok(false);
            }
            super::content::partial_messages(operation.id, lease.attempt_id, |id| id == call_id)
                .await?
        } else {
            Vec::new()
        };
        if last == 1 && partial.is_empty() {
            if !result.messages.is_empty() || !result.result.is_empty() {
                return Ok(false);
            }
        } else {
            if !reason.allows_partial_text()
                || !is_text_request(&operation.request)
                || !result.tools_used.is_empty()
                || result.usage.tool_calls != 0
            {
                return Ok(false);
            }
            if partial.is_empty() {
                let Some(receipt) = partial_text_receipt(&mut transaction, call_id, result).await?
                else {
                    return Ok(false);
                };
                rejected = receipt;
            } else {
                let mut receipt = result_payload(result)?;
                set_partial_messages(&mut receipt, partial);
                rejected = serde_json::from_value(receipt).map_err(|_| StoreError::storage())?;
            }
        }
        let Some(profile) = lock_profile(&mut transaction, route.secondary.profile_id).await?
        else {
            return Ok(false);
        };
        sqlx::query("UPDATE llm_calls SET fallback_profile_id=$2 WHERE id=$1")
            .bind(call_id)
            .bind(profile)
            .execute(&mut *transaction)
            .await?;
        rejected
            .metadata
            .insert("profile_fallback_reason".into(), json!(audit_reason));
        accounting.finish_reason = Some(PROFILE_FAILURE.into());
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

    /// Acquire a fresh permit after verifying the authorized frozen route and
    /// its exact predecessor, with the original operation and deadline intact.
    pub(crate) async fn start_profile_fallback_in(
        &self,
        transaction: &mut Transaction<'_, Postgres>,
        lease: &Lease,
        rejected_call: Uuid,
        admission: &CallAdmission<'_>,
    ) -> Result<Uuid, StoreError> {
        let (operation, _) = verify_lease(transaction, lease).await?;
        if operation.status != InferenceState::Running
            || operation.deadline_expired(database_now(transaction).await?)
            || !allows_profile_fallback(&operation.request)
        {
            return Err(StoreError::Conflict("The inference no longer admits calls"));
        }
        let authority = operation.authority()?;
        let route = ProfileRoute::frozen(&operation, &authority)
            .filter(|route| route.admits(admission))
            .ok_or(StoreError::Conflict(
                "The secondary differs from the frozen profile route",
            ))?;
        validate_admission(admission)?;
        let reason: Option<String> = sqlx::query_scalar(
            "SELECT e.payload#>>'{result,metadata,profile_fallback_reason}'
             FROM llm_calls c JOIN LATERAL (
                 SELECT payload FROM llm_call_events WHERE call_id=c.id ORDER BY sequence DESC LIMIT 1
             ) e ON true
             WHERE c.id=$1 AND c.inference_attempt_id=$2 AND c.status='failed'
               AND c.finish_reason=$3 AND e.payload->>'kind'='result'
               AND c.llm_id=$4 AND c.agent_id=$5 AND c.agent_run_id=$6 AND c.purpose=$7
               AND c.requester_user_id=$8 AND c.fallback_from_llm_id IS NULL
               AND (c.fallback_profile_id=$9 OR c.fallback_profile_id IS NULL)
               AND c.conversation_round_id IS NOT DISTINCT FROM $10
               AND c.work_id IS NOT DISTINCT FROM $11 AND c.work_attempt_id IS NOT DISTINCT FROM $12
               AND c.deep_session_id IS NULL AND c.deep_submission_id IS NULL
               AND NOT EXISTS (
                 SELECT FROM llm_calls prior WHERE prior.inference_attempt_id=$2 AND prior.id<>c.id
                   AND NOT COALESCE((c.conversation_round_id IS NOT NULL OR c.work_id IS NOT NULL)
                     AND prior.status='completed' AND prior.finish_reason='tool_calls'
                     AND prior.conversation_round_id IS NOT DISTINCT FROM c.conversation_round_id
                     AND prior.work_id IS NOT DISTINCT FROM c.work_id
                     AND prior.work_attempt_id IS NOT DISTINCT FROM c.work_attempt_id
                     AND prior.requester_user_id=c.requester_user_id AND prior.agent_id=c.agent_id
                     AND prior.purpose=c.purpose
                     AND prior.agent_run_id=c.agent_run_id AND prior.llm_id=c.llm_id
                     AND prior.fallback_profile_id IS NULL AND prior.started_at<=c.started_at,false)
               )",
        )
        .bind(rejected_call)
        .bind(lease.attempt_id)
        .bind(PROFILE_FAILURE)
        .bind(route.primary_llm_id)
        .bind(route.agent_id)
        .bind(route.run_id)
        .bind(route.purpose)
        .bind(route.requester_id)
        .bind(route.secondary.profile_id)
        .bind(route.conversation_round_id)
        .bind(route.work_id)
        .bind(route.work_attempt_id)
        .fetch_optional(&mut **transaction)
        .await?
        .flatten();
        let reason = reason.ok_or(StoreError::Conflict(
            "The inference has no eligible primary failure",
        ))?;
        admit_profile_call(
            transaction,
            lease,
            &operation,
            &route,
            admission,
            &reason,
            Some(rejected_call),
        )
        .await
    }

    /// Use the frozen alternate when the primary connection policy
    /// refused the primary before transport. Only the real provider call is counted.
    pub(crate) async fn start_connection_fallback_in(
        &self,
        transaction: &mut Transaction<'_, Postgres>,
        lease: &Lease,
        admission: &CallAdmission<'_>,
    ) -> Result<Uuid, StoreError> {
        let (operation, _) = verify_lease(transaction, lease).await?;
        if operation.status != InferenceState::Running
            || operation.deadline_expired(database_now(transaction).await?)
        {
            return Err(StoreError::Conflict("The inference no longer admits calls"));
        }
        let authority = operation.authority()?;
        let route = ProfileRoute::frozen(&operation, &authority)
            .filter(|route| route.admits(admission) && authority.authenticated_direct)
            .ok_or(StoreError::Conflict(
                "The secondary differs from the frozen profile route",
            ))?;
        validate_admission(admission)?;
        let call_exists: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM llm_calls WHERE inference_attempt_id=$1)",
        )
        .bind(lease.attempt_id)
        .fetch_one(&mut **transaction)
        .await?;
        if call_exists {
            return Err(StoreError::Conflict(
                "The inference already has a physical call",
            ));
        }
        if !authority.connection_fallback_prepared
            && !lock_connection_denial(transaction, route.primary_llm_id, route.requester_id)
                .await?
        {
            return Err(StoreError::Conflict(
                "The primary connection is still authorized",
            ));
        }
        admit_profile_call(
            transaction,
            lease,
            &operation,
            &route,
            admission,
            super::super::CONNECTION_FALLBACK_REASON,
            None,
        )
        .await
    }
}

async fn admit_profile_call(
    transaction: &mut Transaction<'_, Postgres>,
    lease: &Lease,
    operation: &Operation,
    route: &ProfileRoute<'_>,
    admission: &CallAdmission<'_>,
    reason: &str,
    primary_call: Option<Uuid>,
) -> Result<Uuid, StoreError> {
    let profile = lock_profile(transaction, route.secondary.profile_id)
        .await?
        .ok_or(StoreError::Conflict(
            "The frozen fallback profile no longer exists",
        ))?;
    let mut request = route.request(&operation.request)?;
    if let Some(primary_call) = primary_call {
        request["profile_fallback_from_call"] = json!(primary_call);
    }
    let call_id = admit_owned_call(transaction, lease, operation, &request, admission).await?;
    sqlx::query(
        "UPDATE llm_calls SET fallback_profile_id=$2,fallback_from_llm_id=$3,fallback_reason=$4
         WHERE id=$1",
    )
    .bind(call_id)
    .bind(profile)
    .bind(route.primary_llm_id)
    .bind(reason)
    .execute(&mut **transaction)
    .await?;
    Ok(call_id)
}

async fn lock_profile(
    transaction: &mut Transaction<'_, Postgres>,
    profile_id: i32,
) -> Result<Option<i32>, StoreError> {
    Ok(
        sqlx::query_scalar("SELECT id FROM llm_profiles WHERE id=$1 FOR KEY SHARE")
            .bind(profile_id)
            .fetch_optional(&mut **transaction)
            .await?,
    )
}

fn is_text_request(request: &Value) -> bool {
    request.pointer("/output/kind").and_then(Value::as_str) == Some("text")
}

fn allows_profile_fallback(request: &Value) -> bool {
    if is_text_request(request) {
        // The text profile router fulfills one SDK request across two providers.
        // Each physical call still acquires its own permit and user budget.
        allows_next_call(request, 0)
    } else {
        allows_follow_up(request)
    }
}

async fn partial_text_receipt(
    transaction: &mut Transaction<'_, Postgres>,
    call_id: Uuid,
    result: &AIResult,
) -> Result<Option<AIResult>, StoreError> {
    let frames: Vec<Value> = sqlx::query_scalar(
        "SELECT payload FROM llm_call_events WHERE call_id=$1 AND sequence>1 ORDER BY sequence",
    )
    .bind(call_id)
    .fetch_all(&mut **transaction)
    .await?;
    let prefix = format!("{call_id}:");
    if frames.is_empty()
        || frames.iter().any(|frame| {
            let message = &frame["message"];
            frame["kind"] != "message"
                || message["type"] != "text"
                || message["content"].as_str().is_none()
                || !message["stream_id"]
                    .as_str()
                    .is_some_and(|id| id.starts_with(&prefix))
                || [
                    "tool_name",
                    "tool_arguments",
                    "tool_result",
                    "tool_call_external_id",
                ]
                .into_iter()
                .any(|field| !message[field].is_null())
        })
    {
        return Ok(None);
    }
    let mut receipt = result_payload(result)?;
    let messages = frames
        .into_iter()
        .map(|mut frame| {
            let mut message = frame["message"].take();
            message["success"] = json!(false);
            message
        })
        .collect();
    set_partial_messages(&mut receipt, messages);
    if let Some(messages) = receipt["messages"].as_array_mut() {
        for message in messages {
            message["stream_mode"] = json!("snapshot");
        }
    }
    Ok(Some(serde_json::from_value(receipt).map_err(|_| {
        StoreError::InvalidRequest("Invalid partial text receipt")
    })?))
}

fn positive_id(value: &Value) -> Option<i32> {
    value
        .as_i64()
        .and_then(|id| i32::try_from(id).ok())
        .filter(|&id| id > 0)
}
