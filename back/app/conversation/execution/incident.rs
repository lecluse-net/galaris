use chrono::{DateTime, Utc};
use serde_json::{Value, json};
use sqlx::PgConnection;
use uuid::Uuid;

use super::{AIResult, DeepClaim, DeepDriver};
use crate::app::incident::{AgentRunFailure, RunOrigin};

/// Chat notices are durable room messages. Only display known machine codes
/// and HTTP statuses, never the provider's free-form response.
pub(in crate::app::conversation) fn provider_notice(
    language: &str,
    metadata: &serde_json::Map<String, Value>,
) -> Option<String> {
    let status = metadata.get("provider_http_status").and_then(Value::as_u64)
        .filter(|status| (400..=599).contains(status));
    let code = metadata.get("provider_error_code").and_then(Value::as_str);
    let (reason, code) = match code {
        Some(code @ "context_length_exceeded") => ([
            "La demande et son contexte dépassent la capacité du modèle.",
            "请求及其上下文超出了模型的容量。",
            "The request and its context exceed the model’s capacity.",
        ], Some(code)),
        Some(code @ ("insufficient_quota" | "usage_limit_reached" | "rate_limit_exceeded")) => ([
            "Le fournisseur du modèle a atteint une limite de quota ou de fréquence.",
            "已达到模型服务的配额或请求频率限制。",
            "The model provider reported a quota or rate limit.",
        ], Some(code)),
        Some(code @ ("invalid_function_parameters" | "invalid_json_schema" | "unsupported_value"
            | "unsupported_parameter" | "model_not_found")) => ([
            "Le fournisseur a refusé le modèle ou les paramètres demandés.",
            "服务提供商拒绝了请求的模型或参数。",
            "The provider rejected the requested model or parameters.",
        ], Some(code)),
        _ if status == Some(400) => ([
            "Le fournisseur du modèle a refusé la requête. Le motif précis n’est pas disponible.",
            "模型服务提供商拒绝了请求，具体原因未知。",
            "The model provider rejected the request. The exact reason is unavailable.",
        ], None),
        _ if status.is_some() => ([
            "L’appel au fournisseur du modèle a échoué.",
            "调用模型服务失败。",
            "The request to the model provider failed.",
        ], None),
        _ => return None,
    };
    let reason = reason[match language { "fr" => 0, "zh" => 1, _ => 2 }];
    let detail = status.map(|value| format!("HTTP {value}")).into_iter()
        .chain(code.map(str::to_owned)).collect::<Vec<_>>().join(" · ");
    Some(format!("{reason} ({detail})"))
}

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
