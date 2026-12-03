//! The explicitly configured Gemini OpenAI-compatible text Task contract.

use serde_json::{Value, json};

use crate::sse::Decoder;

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

enum Phase {
    Text,
    Stopped,
    Metered(Value),
    Done(Value),
}

/// A Chat receipt may attach usage to the stop choice or send a usage-only
/// frame immediately after it. Neither form is complete without [DONE].
pub(super) fn receipt(stream: &[u8]) -> Result<(String, Value), &'static str> {
    let mut decoder = Decoder::default();
    let mut phase = Phase::Text;
    let mut id = String::new();
    let mut text = String::new();
    decoder.push(stream, |data, _| {
        if matches!(phase, Phase::Done(_)) {
            return Err("data followed the completed Gemini stream");
        }
        let data = std::str::from_utf8(data).map_err(|_| "invalid Gemini stream data")?;
        if data.trim() == "[DONE]" {
            let Phase::Metered(usage) = std::mem::replace(&mut phase, Phase::Stopped) else {
                return Err("Gemini stream ended without a final text choice and usage");
            };
            phase = Phase::Done(usage);
            return Ok(());
        }
        let payload: Value =
            serde_json::from_str(data).map_err(|_| "invalid Gemini stream event")?;
        if !payload["error"].is_null() {
            return Err("Gemini reported a stream error");
        }
        if payload["model"] != MODEL || payload["object"] != "chat.completion.chunk" {
            return Err("Gemini stream does not match the admitted model or wire");
        }
        let frame_id = payload["id"]
            .as_str()
            .filter(|id| !id.is_empty())
            .ok_or("Gemini stream omitted its request identifier")?;
        if id.is_empty() {
            id = frame_id.to_owned();
        } else if id != frame_id {
            return Err("Gemini changed its request identifier");
        }
        let choices = payload["choices"]
            .as_array()
            .ok_or("invalid Gemini choices")?
            .as_slice();
        match (&phase, choices) {
            (Phase::Text, [choice]) => {
                let delta = &choice["delta"];
                if choice["index"] != 0
                    || !delta.is_object()
                    || !(delta["role"].is_null() || delta["role"] == "assistant")
                    || ["tool_calls", "function_call", "refusal", "audio"]
                        .into_iter()
                        .any(|key| present(&delta[key]))
                {
                    return Err("Gemini returned a choice outside the text-only profile");
                }
                // Thought summaries/signatures are not response text and are
                // never projected into the receipt, even if Gemini sends them.
                match &delta["content"] {
                    Value::Null => {}
                    Value::String(fragment) => text.push_str(fragment),
                    _ => return Err("Gemini returned non-text content"),
                }
                match &choice["finish_reason"] {
                    Value::Null => {}
                    Value::String(reason) if reason == "stop" => {
                        phase = if payload["usage"].is_null() {
                            Phase::Stopped
                        } else {
                            Phase::Metered(normalize_usage(&payload["usage"])?)
                        };
                    }
                    _ => return Err("Gemini did not finish with a complete text answer"),
                }
            }
            (Phase::Stopped, []) => phase = Phase::Metered(normalize_usage(&payload["usage"])?),
            _ => return Err("Gemini returned unsupported choices or frame order"),
        }
        Ok(())
    })?;
    decoder.finish()?;
    match phase {
        Phase::Done(usage) if !text.trim().is_empty() => {
            Ok((text, json!({"id": id, "usage": usage})))
        }
        _ => Err("Gemini omitted a complete text receipt"),
    }
}

fn present(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::String(value) => !value.is_empty(),
        Value::Array(value) => !value.is_empty(),
        _ => true,
    }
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
