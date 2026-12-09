use chrono::{DateTime, Utc};
use serde_json::{Value, json};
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
    error: Option<String>,
    trace: Value,
}

async fn snapshot(db: &mut PgConnection, call_id: Uuid) -> Result<(), sqlx::Error> {
    let context: Option<Context> = sqlx::query_as(
        "SELECT completed_at,work_id,work_attempt_id,conversation_round_id,process_run_id,
            agent_id,agent_run_id,provider_code,effective_model,left(error,200000) AS error,
            jsonb_build_object(
                'id', id, 'purpose', purpose, 'status', status, 'stream', stream,
                'provider_name', provider_name, 'provider_code', provider_code,
                'requested_model', requested_model, 'effective_model', effective_model,
                'reasoning_effort', reasoning_effort,
                'request_messages', CASE WHEN octet_length(request_messages::text)>1000000
                    THEN jsonb_build_object('trace_truncated',true) ELSE request_messages END,
                'prompt', left(prompt,200000), 'system_prompt', left(system_prompt,200000),
                'response_text', left(response_text,200000), 'reasoning', left(reasoning,200000),
                'tool_calls', CASE WHEN octet_length(tool_calls::text)>1000000
                    THEN jsonb_build_object('trace_truncated',true) ELSE tool_calls END,
                'raw_response', left(raw_response,200000), 'finish_reason', finish_reason,
                'usage', usage, 'input_tokens', input_tokens, 'output_tokens', output_tokens,
                'total_tokens', total_tokens, 'cache_read_tokens', cache_read_tokens,
                'cache_write_tokens', cache_write_tokens, 'reasoning_tokens', reasoning_tokens,
                'cost', cost, 'inference_cost', inference_cost,
                'upstream_request_external_id', upstream_request_id,
                'error', left(error,200000), 'started_at', started_at,
                'first_token_at', first_token_at, 'completed_at', completed_at, 'duration', duration,
                'payload_truncated', (length(prompt)>200000 OR length(system_prompt)>200000
                     OR length(response_text)>200000 OR length(reasoning)>200000
                     OR length(raw_response)>200000 OR length(COALESCE(error,''))>200000
                     OR octet_length(request_messages::text)>1000000 OR octet_length(tool_calls::text)>1000000)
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
            if error_type.is_empty() || error_type.len() > 300 || error_type.contains(' ') {
                "LLMCallError"
            } else {
                error_type
            };
        let trace = [
            ("source".into(), json!("llm_call")),
            ("llm_call".into(), context.trace),
        ]
        .into_iter()
        .collect();
        let key = format!("llm-call:{call_id}");
        record(
            db,
            FailureEvent {
                idempotency_key: &key,
                occurred_at: context.completed_at.unwrap_or_else(Utc::now),
                phase: "provider_response",
                error_type,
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
                ..Default::default()
            },
        )
        .await?;
    }
    Ok(())
}

#[cfg(test)]
mod tests;
