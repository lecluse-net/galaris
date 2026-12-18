//! Synthetic provider stream for end-to-end Work and Chat tests using the pinned client.
use axum::{http::header::CONTENT_TYPE, response::IntoResponse};
use serde_json::{Value, json};

pub(crate) fn message(
    model: &str,
    step: u64,
    block: Value,
    delta: Value,
    reason: &str,
    (input, output): (u32, u32),
) -> impl IntoResponse + use<> {
    let events = [
        json!({"type":"message_start","message":{"type":"message","id":format!("msg_work_{step}"),"role":"assistant",
            "model":model,"content":[],"stop_reason":null,"stop_sequence":null,
            "usage":{"input_tokens":input,"output_tokens":0}}}),
        json!({"type":"content_block_start","index":0,"content_block":block}),
        json!({"type":"content_block_delta","index":0,"delta":delta}),
        json!({"type":"content_block_stop","index":0}),
        json!({"type":"message_delta","delta":{"stop_reason":reason,"stop_sequence":null},"usage":{"output_tokens":output}}),
        json!({"type":"message_stop"}),
    ];
    let body: String = events
        .iter()
        .map(|event| {
            format!(
                "event: {}\ndata: {event}\n\n",
                event["type"].as_str().unwrap()
            )
        })
        .collect();
    ([(CONTENT_TYPE, "text/event-stream")], body)
}

// Rig needs a model with a published output limit for text-only turns.
// All traffic goes to the test's loopback server, including SDK calls.
pub(crate) const EXECUTOR: &str = "claude-sonnet-4-6";
pub(crate) const PLANNER: &str = "claude-haiku-4-5";
pub(crate) const SECRET: &str = "synthetic-chat-work-provider";

pub(crate) async fn configure(
    pool: &sqlx::PgPool,
    standard: i32,
    high: Option<i32>,
    endpoint: &str,
    key: &crate::core::params::crypto::Encryption,
) {
    let rows = sqlx::query(
        "WITH executor AS (
            INSERT INTO public.llm_providers(name,catalog_code,base_url,api_key,max_concurrent_calls)
            VALUES($1,'anthropic-api',$2,$3,2) RETURNING id
         ) UPDATE public.llms SET llm_provider_id=executor.id,
           llm_name=CASE WHEN llms.id=$4 THEN $5 ELSE $6 END
           FROM executor WHERE llms.id IN ($4,$7)",
    )
    .bind(format!("Synthetic Work executor {standard}"))
    .bind(endpoint)
    .bind(key.encrypt(SECRET))
    .bind(standard)
    .bind(EXECUTOR)
    .bind(PLANNER)
    .bind(high)
    .execute(pool).await.unwrap();
    assert_eq!(rows.rows_affected(), 1 + u64::from(high.is_some()));
}

pub(crate) fn prompt(content: &Value) -> &str {
    content
        .as_str()
        .or_else(|| {
            content
                .as_array()?
                .iter()
                .rev()
                .filter_map(|b| b["text"].as_str())
                .find(|t| !t.starts_with("<system-reminder>"))
        })
        .expect("Work prompt")
}
