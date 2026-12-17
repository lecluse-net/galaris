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
