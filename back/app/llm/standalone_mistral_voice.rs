//! Tool-free Chat Completions for the fixed Mistral Small Voice profile.

use serde_json::{Value, json};

pub(super) const MODEL: &str = "mistral-small-2603";

pub(super) fn body(history: Value) -> Value {
    json!({"model":MODEL, "messages":history, "stream":true,
        "reasoning_effort":"none", "tool_choice":"none"})
}

fn usage(raw: &Value) -> Result<Value, &'static str> {
    let error = "Mistral Voice final usage is incomplete or inconsistent";
    let count = |value: &Value| value.as_u64().filter(|n| *n <= i32::MAX as u64);
    let input = count(&raw["prompt_tokens"]).ok_or(error)?;
    let output = count(&raw["completion_tokens"]).ok_or(error)?;
    let total = count(&raw["total_tokens"]).ok_or(error)?;
    let cached = if raw["prompt_tokens_details"]["cached_tokens"].is_null() {
        0
    } else {
        count(&raw["prompt_tokens_details"]["cached_tokens"]).ok_or(error)?
    };
    if input + output != total || cached > input {
        return Err(error);
    }
    Ok(json!({"input_tokens":input, "output_tokens":output, "total_tokens":total,
        "input_tokens_details":{"cached_tokens":cached}}))
}

pub(super) fn receipt(stream: &[u8]) -> Result<(String, Value), &'static str> {
    crate::standalone_chat::compatible_receipt(stream, MODEL, usage)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mistral_needs_done_after_its_metered_last_text_delta() {
        let last = json!({"id":"physical-ack", "object":"chat.completion.chunk", "model":MODEL,
            "choices":[{"index":0,"delta":{"content":"Final text"},"finish_reason":"stop"}],
            "usage":{"prompt_tokens":9,"completion_tokens":6,"total_tokens":15,
                "prompt_tokens_details":{"cached_tokens":3}}});
        let partial = format!("data: {last}\n\n");
        assert!(receipt(partial.as_bytes()).is_err());
        let full = format!("{partial}data: [DONE]\n\n");
        let (text, ack) = receipt(full.as_bytes()).unwrap();
        assert_eq!(text, "Final text");
        assert_eq!(ack["usage"]["input_tokens_details"]["cached_tokens"], 3);
    }
}
