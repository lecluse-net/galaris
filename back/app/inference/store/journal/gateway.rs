//! A Claude gateway permit belongs to the provider call. The signed
//! inference attempt only selects the parent directory and never turns
//! a gateway call into a worker-owned call.
use std::sync::OnceLock;

use chrono::{DateTime, Utc};

use super::super::files;
use super::{AIMessage, CallAdmission, PgConnection, StoreError, Uuid, Value, json};
use crate::app::inference::contracts::MessageType;

pub(super) struct Trace {
    pub run: Uuid,
    pub first_output: OnceLock<DateTime<Utc>>,
}

impl Trace {
    pub fn observe(&self, message: &AIMessage) {
        if message.message_type == MessageType::Text
            && message.tool_name.is_none()
            && !message.content.is_empty()
        {
            self.first_output.get_or_init(Utc::now);
        }
    }
}

pub(crate) struct GatewayFallback {
    pub primary: Uuid,
    pub model: crate::app::llm::profile_selection::FallbackModel,
    pub reason: super::ProfileFallbackReason,
}

/// Token estimates and billable generations obey the same signed scope.
pub(crate) async fn check_gateway_attempt(
    db: &mut PgConnection,
    attempt: Option<Uuid>,
    requester: Option<i32>,
    admission: &CallAdmission<'_>,
    origin: &Value,
    fallback: Option<&GatewayFallback>,
) -> Result<Option<(Uuid, Value)>, StoreError> {
    let Some(attempt) = attempt else {
        if fallback.is_some() { return Err(StoreError::LostLease); }
        return Ok(None);
    };
    // The pinned SDK can submit a new request after a permanent 400/422,
    // even with transport retries disabled. The settled rejection closes
    // this signed attempt only. A new attempt keeps its own authority.
    let (run, input, active) = sqlx::query_as::<_, (Uuid, Option<Value>, bool)>(
        "SELECT i.id, CASE WHEN i.request ? 'run_file' THEN i.request END,
                coalesce(i.status='running' AND i.generation=a.number AND a.status='running'
                  AND a.lease_expires_at>clock_timestamp() AND i.authority->'manual_driver'='true'::jsonb
                  AND i.requester_user_id IS NOT DISTINCT FROM $2, false)
         FROM llm_inference_attempts a JOIN llm_inferences i ON i.id=a.inference_id
         WHERE a.id=$1
           AND NOT EXISTS (
               SELECT FROM llm_calls c
               JOIN llm_call_events e ON e.call_id=c.id AND e.sequence=1
               WHERE c.agent_run_id=$3 AND c.inference_attempt_id IS NULL
                 AND c.status='failed' AND c.error='invalid_request'
                 AND e.payload#>>'{producer,parent,attempt_id}'=a.id::text
           )
         FOR SHARE OF i, a",
    )
    .bind(attempt)
    .bind(requester)
    .bind(admission.run_id)
    .fetch_optional(&mut *db)
    .await?
    .ok_or(StoreError::LostLease)?;
    if !active {
        return Err(StoreError::LostLease);
    }
    let Some(input) = input else {
        if fallback.is_some() { return Err(StoreError::LostLease); }
        // Historical SQL executions retain their original physical journal.
        return Ok(None);
    };
    if input["run_id"] != json!(admission.run_id)
        || input["purpose"] != admission.purpose
        || input["agent_id"] != json!(admission.agent_id)
        || input["origin"] != *origin
        || !input["run_file"].is_string()
    {
        return Err(StoreError::LostLease);
    }
    if let Some(retry) = fallback {
        if admission.work_id.is_none() || admission.purpose != "agent.exec"
            || admission.llm_id != retry.model.llm_id || input["gateway_fallback"] != json!(retry.model)
            || input["llm_id"] == admission.llm_id
            || !sqlx::query_scalar::<_, bool>(
                "SELECT EXISTS(SELECT FROM llm_calls c JOIN llm_call_events e ON e.call_id=c.id AND e.sequence=1
                 JOIN llm_profiles p ON p.id=$6
                 WHERE c.id=$1 AND c.status='failed' AND c.work_attempt_id=$2 AND c.agent_run_id=$3
                   AND c.purpose='agent.exec' AND c.fallback_from_llm_id IS NULL
                   AND e.payload#>>'{producer,parent,attempt_id}'=$4::uuid::text
                   AND to_jsonb(c.llm_id)=$5 FOR SHARE OF p)")
                .bind(retry.primary).bind(admission.work_attempt_id).bind(admission.run_id)
                .bind(attempt).bind(&input["llm_id"]).bind(retry.model.profile_id).fetch_one(db).await?
        {
            return Err(StoreError::LostLease);
        }
    } else if input["llm_id"] != admission.llm_id {
        return Err(StoreError::LostLease);
    }
    Ok(Some((run, input)))
}

pub(super) async fn project(
    parent: Option<(Uuid, Value)>,
    attempt: Option<Uuid>,
    request: &Value,
    admission: &CallAdmission<'_>,
) -> Result<Option<(Trace, Value)>, StoreError> {
    let Some((run, input)) = parent else {
        return Ok(None);
    };
    // The bridge has already removed native frames, tool payloads and
    // media. Keep only the actual visible provider transcript on disk.
    let reference = files::write_blob(
        run,
        &json!({
            "prompt": request["prompt"],
            "system_prompt": request["system_prompt"],
            "history": request["history"],
        }),
    )
    .await?;
    let header = json!({
        "gateway_attempt": attempt, "run_file": input["run_file"], "alternate_ref": reference,
        "agent_run_id": admission.run_id, "llm_id": admission.llm_id,
        "origin": input["origin"], "purpose": admission.purpose, "protocol": "anthropic",
        "correlation_ref": request["correlation_ref"], "reasoning_effort": request["reasoning_effort"],
    });
    Ok(Some((Trace { run, first_output: OnceLock::new() }, header)))
}
