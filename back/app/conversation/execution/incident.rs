use chrono::{DateTime, Utc};
use serde_json::{Value, json};
use sqlx::PgConnection;
use uuid::Uuid;

use super::{AIResult, DeepClaim, DeepDriver};
use crate::app::incident::{AgentRunFailure, RunOrigin};

/// Deep events are visible in Chat. Never include a provider message or
/// arbitrary metadata from the execution journal.
pub(super) fn deep_failure(metadata: &serde_json::Map<String, Value>) -> Value {
    let error = metadata.get("error_code").and_then(Value::as_str);
    let provider = metadata.get("provider_error_code").and_then(Value::as_str);
    let status = metadata
        .get("provider_http_status")
        .and_then(Value::as_u64)
        .filter(|status| (400..=599).contains(status));
    let code = match error {
        Some("deadline") => "timeout",
        Some("forbidden") => "access",
        Some("outcome_unknown") => "effect_unknown",
        _ if matches!(
            provider,
            Some("insufficient_quota" | "usage_limit_reached" | "rate_limit_exceeded")
        ) => "quota",
        _ if status.is_some() => return json!({"code":"http", "http_status":status}),
        _ if provider == Some("invalid_function_parameters") => "tool_schema",
        Some("invalid_request" | "model_not_found") => "configuration",
        Some("protocol" | "invalid_output") => "protocol",
        _ if metadata.get("provider_call_failed") == Some(&Value::Bool(true)) => "provider",
        Some("unavailable") => "unavailable",
        _ => "runtime",
    };
    json!({"code":code, "http_status":null})
}

pub(super) async fn capture_deep_failure(
    db: &mut PgConnection,
    deep: &DeepClaim,
    result: &AIResult,
    attempt_id: Uuid,
    completed_at: DateTime<Utc>,
) {
    AgentRunFailure {
        run_id: deep.submission_id,
        agent_id: deep.agent_id,
        origin: RunOrigin::Deep {
            session_id: deep.session_id,
            attempt_id,
            attempt_qualified: deep.driver == DeepDriver::ClaudeEmbedded,
        },
        driver_code: deep.driver.code(),
        model_code: &deep.model_code,
        request_limit: deep.request_limit,
        completed_at,
        error: result
            .metadata
            .get("error")
            .and_then(Value::as_str)
            .filter(|value| !value.is_empty())
            .or_else(|| (!result.result.is_empty()).then_some(result.result.as_str())),
        error_type: result.metadata.get("error_type").and_then(Value::as_str),
        lease: deep.lease_token,
        private_inputs: &[&result.prompt, &result.system_prompt],
    }
    .capture(db)
    .await;
}
