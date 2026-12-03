//! The explicitly configured Gemini OpenAI-compatible text Task contract.

use serde_json::{Value, json};

use crate::standalone_chat::compatible_receipt;

pub(super) const CATALOG: &str = "gemini";
pub(super) const HOST: &str = "generativelanguage.googleapis.com";
pub(super) const BASE_PATH: &str = "/v1beta/openai";
pub(super) const PATH: &str = "/chat/completions";
const MODEL: &str = "gemini-3.5-flash-lite";
const EFFORT: &str = "low";

pub(super) fn qualified(model: &str, effort: Option<&str>) -> bool {
    model == MODEL && effort == Some(EFFORT)
}

pub(super) fn body(model: String, prompt: String, instructions: String) -> Value {
    json!({
        "model": model, "messages": [
            {"role": "system", "content": instructions},
            {"role": "user", "content": prompt},
        ],
        "reasoning_effort": EFFORT, "stream": true, "stream_options": {"include_usage": true},
    })
}

/// A Chat receipt may attach usage to the stop choice or send a usage-only
/// frame immediately after it. Neither form is complete without [DONE].
pub(super) fn receipt(stream: &[u8]) -> Result<(String, Value), &'static str> {
    compatible_receipt(stream, MODEL, normalize_usage)
}

fn normalize_usage(raw: &Value) -> Result<Value, &'static str> {
    let error = "Gemini final usage is incomplete or inconsistent";
    let count = |value: &Value| {
        value
            .as_u64()
            .filter(|n| *n <= i32::MAX as u64)
            .ok_or(error)
    };
    let optional = |value: &Value| if value.is_null() { Ok(0) } else { count(value) };
    let input = count(&raw["prompt_tokens"])?;
    let completion = count(&raw["completion_tokens"])?;
    let total = count(&raw["total_tokens"])?;
    let cache = optional(&raw["prompt_tokens_details"]["cached_tokens"])?;
    let reasoning = optional(&raw["completion_tokens_details"]["reasoning_tokens"])?;
    if cache > input {
        return Err(error);
    }
    // Reasoning is billed at the output rate. Only count an itemized split
    // when it is corroborated by the provider total; don't add it twice.
    let output = if total == input + completion && reasoning <= completion {
        completion
    } else if total == input + completion + reasoning {
        completion + reasoning
    } else {
        return Err(error);
    };
    Ok(json!({
        "prompt_tokens": input, "completion_tokens": completion, "total_tokens": total,
        "prompt_tokens_details": {"cached_tokens": cache},
        "completion_tokens_details": {"reasoning_tokens": reasoning},
        "input_tokens": input, "output_tokens": output,
        "input_tokens_details": {"cached_tokens": cache},
        "output_tokens_details": {"reasoning_tokens": reasoning},
    }))
}
