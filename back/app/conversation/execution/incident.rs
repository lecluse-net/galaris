use chrono::{DateTime, Utc};
use serde_json::{Value, json};
use sqlx::PgConnection;
use uuid::Uuid;

use super::{AIResult, DeepClaim, DeepDriver, InferenceError, RoundClaim};
use crate::app::incident::{AgentRunFailure, RunOrigin};

/// Use the durable attempt, never the room, as the deduplication boundary.
/// A successful provider response does not imply a successful round.
pub(in crate::app::conversation) async fn capture_round_failure(
    db: &mut PgConnection,
    round: &RoundClaim,
    code: &str,
) {
    use crate::app::incident::{FailureEvent, observe, record};
    observe(db, round.attempt_id, async |db| {
        let row: Option<(i32, DateTime<Utc>, Option<String>, String)> = sqlx::query_as(
            "SELECT a.attempt_number,a.finished_at,r.driver_code,r.status
             FROM public.conversation_round_attempts a
             JOIN public.conversation_rounds r ON r.id=a.round_id
             WHERE a.id=$1 AND r.id=$2 AND a.status='ERROR' AND a.finished_at IS NOT NULL",
        )
        .bind(round.attempt_id)
        .bind(round.round_id)
        .fetch_optional(&mut *db)
        .await?;
        let Some((number, occurred_at, driver, status)) = row else { return Ok(()) };
        let key = format!("conversation-round:{}:{}", round.round_id, round.attempt_id);
        let message = match code {
            "round_lease_lost" => "The conversation worker lost its round lease.",
            "work_preparation" => "The conversation round could not prepare the Work.",
            "invalid_reply" => "The conversation round could not deliver the generated reply.",
            _ => "The conversation round failed during inference.",
        };
        record(db, FailureEvent {
            idempotency_key: &key,
            phase: "conversation_round",
            error_type: "ConversationRoundError",
            error_code: Some(code),
            error_message: message,
            occurred_at,
            attempt_number: Some(number),
            conversation_round_id: Some(round.round_id),
            run_uuid: Some(round.round_id),
            agent_id: Some(round.agent_id),
            driver_code: driver.as_deref(),
            model_code: Some(&round.model_code),
            trace: [
                ("source".into(), json!("conversation_round")),
                ("attempt_id".into(), json!(round.attempt_id)),
                ("status".into(), json!(status)),
            ].into_iter().collect(),
            ..Default::default()
        }).await?;
        Ok(())
    }).await;
}

/// Only translate known diagnostics. Historical error text can contain private data.
pub(super) fn failure_reason(language: &str, metadata: &serde_json::Map<String, Value>) -> Option<String> {
    let code = metadata.get("error_code").and_then(Value::as_str)
        .or_else(|| metadata.get("problem_code").and_then(Value::as_str))?;
    let detail = metadata.get("error").and_then(Value::as_str);
    let reason = match code {
        "provider" => {
            if let Some(notice) = provider_notice(language, metadata) {
                return Some(notice);
            }
            ["L’appel au fournisseur du modèle a échoué.", "调用模型服务失败。", "The model provider request failed."]
        }
        "protocol" if detail == Some("Invalid tool proposal") => [
            "Le modèle a proposé un appel d’outil invalide.", "模型提出了无效的工具调用。", "The model proposed an invalid tool call.",
        ],
        "protocol" if detail == Some("Incomplete native tool response") => [
            "Le modèle a renvoyé un appel d’outil incomplet.", "模型返回的工具调用不完整。", "The model returned an incomplete tool call.",
        ],
        "protocol" => ["La réponse du modèle ne respecte pas le protocole attendu.", "模型响应不符合预期协议。", "The model response violated the expected protocol."],
        "invalid_output" => ["La réponse du modèle ne respecte pas le format demandé.", "模型响应不符合请求的格式。", "The model response did not match the requested format."],
        "invalid_request" => ["La demande d’inférence est invalide.", "推理请求无效。", "The inference request was invalid."],
        "forbidden" if detail == Some(InferenceError::ConnectionDenied.to_string().as_str()) => [
            "L’accès à la connexion du modèle a été refusé.", "模型连接访问被拒绝。", "Access to the model connection was denied.",
        ],
        "forbidden" => ["L’opération demandée n’est pas autorisée.", "请求的操作未经授权。", "The requested operation was not authorized."],
        "model_not_found" => ["Le modèle demandé est introuvable ou non configuré.", "找不到请求的模型或尚未配置。", "The requested model was missing or not configured."],
        "unavailable" if metadata.get("round_lease_lost") == Some(&Value::Bool(true)) => {
            return Some(lease_lost_reason(language).to_owned());
        }
        "unavailable" if detail == Some("The model provider is at capacity") => [
            "Le fournisseur du modèle a atteint sa capacité de traitement.", "模型服务已达到处理容量上限。", "The model provider is at capacity.",
        ],
        "unavailable" if detail == Some("Another inference occupies this budget") => [
            "Une autre requête utilise déjà ce budget d’inférence.", "另一项请求正在使用此推理预算。", "Another request is using this inference budget.",
        ],
        "unavailable" if detail == Some("Media analysis failed.") => [
            "L’analyse du fichier multimédia a échoué.", "媒体文件分析失败。", "Media analysis failed.",
        ],
        "unavailable" => ["Le service d’inférence est indisponible.", "推理服务不可用。", "The inference service was unavailable."],
        "outcome_unknown" => ["L’inférence a été interrompue sans résultat confirmé.", "推理中断，结果未确认。", "Inference was interrupted without a confirmed outcome."],
        "deadline" => ["Le délai de réponse a expiré.", "回复超时。", "The response timed out."],
        "budget_exhausted" => ["Le budget d’inférence est épuisé.", "推理预算已耗尽。", "The inference budget was exhausted."],
        "request_limit" => ["La prochaine requête dépasserait la limite autorisée.", "下一次请求将超出请求次数限制。", "The next request would exceed the request limit."],
        "output_retries_exhausted" => ["Le nombre de tentatives de correction de la réponse est épuisé.", "已用尽响应修正重试次数。", "The output retry limit was reached."],
        "storage" => [
            "Le serveur n’a pas pu lire ou enregistrer les données nécessaires à la réponse. La cause précise n’a pas été enregistrée.",
            "服务器无法读取或保存回复所需的数据。未记录具体原因。",
            "The server could not read or save data needed for the reply. The exact cause was not recorded.",
        ],
        _ => return None,
    };
    Some(reason[match language { "fr" => 0, "zh" => 1, _ => 2 }].to_owned())
}

pub(super) fn lease_lost_reason(language: &str) -> &'static str {
    match language {
        "fr" => "Le délai accordé au serveur pour traiter ce message a expiré avant qu’il puisse valider la réponse.",
        "zh" => "服务器处理此消息的授权已到期，无法确认回复。",
        _ => "The server’s time to process this message expired before it could confirm the reply.",
    }
}

pub(super) fn unknown_reason(language: &str) -> &'static str {
    match language {
        "fr" => "La génération de la réponse a échoué. La cause précise n’a pas été enregistrée.",
        "zh" => "生成回复失败，未记录具体原因。",
        _ => "Reply generation failed. The exact cause was not recorded.",
    }
}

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
    if !crate::app::incident::reportable(&result.metadata) {
        return;
    }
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
