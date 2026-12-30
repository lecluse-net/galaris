use chrono::{DateTime, Utc};
use serde_json::{Value, json, value::RawValue};
use sqlx::{FromRow, PgConnection};
use uuid::Uuid;

use crate::app::incident::{FailureEvent, observe, record};

/// Keep diagnostics subordinate to the physical call outcome. A failed
/// observation rolls back only its savepoint; it never reopens a call or
/// consumes its provider permit a second time.
pub(super) async fn capture_failure(connection: &mut PgConnection, call_id: Uuid) {
    observe(connection, call_id, async |db| snapshot(db, call_id).await).await;
}

#[derive(FromRow)]
struct Context {
    completed_at: Option<DateTime<Utc>>,
    work_id: Option<Uuid>,
    work_attempt_id: Option<Uuid>,
    conversation_round_id: Option<Uuid>,
    process_run_id: Option<Uuid>,
    agent_id: Option<i32>,
    agent_run_id: Option<Uuid>,
    provider_code: Option<String>,
    effective_model: String,
    embedding: Option<Value>,
    error: Option<String>,
    trace: sqlx::types::Json<Box<RawValue>>,
}

async fn snapshot(db: &mut PgConnection, call_id: Uuid) -> Result<(), sqlx::Error> {
    let context: Option<Context> = sqlx::query_as(
        "SELECT completed_at,work_id,work_attempt_id,conversation_round_id,process_run_id,
            agent_id,agent_run_id,COALESCE(provider_code, CASE WHEN purpose='profile.embedding'
                THEN (SELECT p.provider_type FROM llms m JOIN llm_providers p ON p.id=m.llm_provider_id
                      WHERE m.id=llm_calls.llm_id) END) AS provider_code,effective_model,error,
            CASE WHEN purpose='profile.embedding' THEN (
                SELECT payload #> '{result,metadata,embedding_diagnostic}'
                FROM llm_call_events WHERE call_id=llm_calls.id ORDER BY sequence DESC LIMIT 1
            ) END AS embedding,
            jsonb_build_object(
                'id', id, 'purpose', purpose, 'status', status, 'stream', stream,
                'provider_name', provider_name, 'provider_code', provider_code,
                'requested_model', requested_model, 'effective_model', effective_model,
                'reasoning_effort', reasoning_effort,
                'request_messages', request_messages,
                'prompt', prompt, 'system_prompt', system_prompt,
                'response_text', response_text, 'reasoning', reasoning,
                'tool_calls', tool_calls,
                'raw_response', raw_response, 'finish_reason', finish_reason,
                'usage', usage, 'input_tokens', input_tokens, 'output_tokens', output_tokens,
                'total_tokens', total_tokens, 'cache_read_tokens', cache_read_tokens,
                'cache_write_tokens', cache_write_tokens, 'reasoning_tokens', reasoning_tokens,
                'cost', cost, 'inference_cost', inference_cost,
                'upstream_request_external_id', upstream_request_id,
                'error', error, 'started_at', started_at,
                'first_token_at', first_token_at, 'completed_at', completed_at, 'duration', duration,
                'payload_truncated', false
            ) AS trace
         FROM public.llm_calls WHERE id=$1 AND status='failed'",
    ).bind(call_id).fetch_optional(&mut *db).await?;
    if let Some(context) = context {
        let error = context
            .error
            .as_deref()
            .unwrap_or("LLM call ended with status failed");
        let error_type = error.split_once(':').map_or(error, |(left, _)| left).trim();
        let error_type =
            if error_type.is_empty() || error_type.contains(' ') {
                "LLMCallError"
            } else {
                error_type
            };
        let mut trace = serde_json::Map::new();
        trace.insert("source".into(), json!("llm_call"));
        let mut code = None;
        let mut retryable = None;
        if let Some(detail) = context.embedding {
            code = detail["http_status"].as_u64().map(|status| status.to_string())
                .or_else(|| detail["reason"].as_str().map(str::to_owned));
            retryable = detail["retryable"].as_bool();
            trace.insert("embedding".into(), detail);
        }
        let key = format!("llm-call:{call_id}");
        record(
            db,
            FailureEvent {
                idempotency_key: &key,
                occurred_at: context.completed_at.unwrap_or_else(Utc::now),
                phase: "provider_response",
                error_type,
                error_code: code.as_deref(),
                retryable,
                error_message: error,
                will_retry: Some(false),
                work_id: context.work_id,
                work_attempt_id: context.work_attempt_id,
                llm_call_id: Some(call_id),
                conversation_round_id: context.conversation_round_id,
                process_run_id: context.process_run_id,
                agent_id: context.agent_id,
                run_uuid: context.agent_run_id,
                provider_code: context.provider_code.as_deref(),
                model_code: Some(&context.effective_model),
                trace,
                raw_trace: [("llm_call".into(), context.trace.0)].into_iter().collect(),
                ..Default::default()
            },
        )
        .await?;
    }
    Ok(())
}

#[cfg(test)]
#[path = "../../tests/store/journal/incident/mod.rs"]
mod tests;
