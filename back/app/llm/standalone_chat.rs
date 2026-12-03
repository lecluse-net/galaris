//! The direct DeepSeek text-only Chat Completions contract for standalone Tasks.

use serde_json::{Value, json};

use crate::sse::Decoder;

pub(super) const CATALOG: &str = "deepseek";
pub(super) const HOST: &str = "api.deepseek.com";
pub(super) const PATH: &str = "/chat/completions";

/// Admit the direct model with an explicit supported effort. The general
/// bridge can map e.g. medium to high. This lane never changes the effort.
pub(super) fn qualified(model: &str, effort: Option<&str>) -> bool {
    model == "deepseek-v4-pro" && matches!(effort, Some("none" | "low" | "high" | "max"))
}

pub(super) fn body(model: String, prompt: String, instructions: String, effort: Option<&str>) -> Value {
    let mut body = json!({
        "model": model,
        "messages": [
            {"role": "system", "content": instructions},
            {"role": "user", "content": prompt},
        ],
        "thinking": {"type": if effort.is_some() { "enabled" } else { "disabled" }},
        "stream": true,
        "stream_options": {"include_usage": true},
    });
    if let Some(effort) = effort {
        body["reasoning_effort"] = effort.into();
    }
    body
}

/// The last choice carries the provider's usage, and the stream ends with
/// [DONE]. Neither a text fragment nor EOF alone constitutes a receipt.
pub(super) fn receipt(stream: &[u8], reasoning: bool) -> Result<(String, Value), &'static str> {
    let mut decoder = Decoder::default();
    let mut id = None::<String>;
    let mut text = String::new();
    let mut usage = None;
    let mut done = false;
    decoder.push(stream, |data, _| {
        if done {
            return Err("data followed the completed DeepSeek stream");
        }
        let data = std::str::from_utf8(data).map_err(|_| "invalid DeepSeek stream data")?;
        if data.trim() == "[DONE]" {
            if usage.is_none() {
                return Err("DeepSeek stream ended without a final text choice and usage");
            }
            done = true;
            return Ok(());
        }
        if usage.is_some() {
            return Err("DeepSeek sent a second final choice");
        }
        let payload: Value = serde_json::from_str(data).map_err(|_| "invalid DeepSeek event")?;
        if !payload["error"].is_null() {
            return Err("DeepSeek reported a stream error");
        }
        let frame_id = payload["id"].as_str().filter(|id| !id.is_empty())
            .ok_or("DeepSeek stream omitted its request identifier")?;
        if let Some(prior) = id.as_deref() {
            if prior != frame_id {
                return Err("DeepSeek changed its request identifier");
            }
        } else {
            id = Some(frame_id.to_owned());
        }
        let Some([choice]) = payload["choices"].as_array().map(Vec::as_slice) else {
            return Err("expected one DeepSeek text choice");
        };
        let delta = &choice["delta"];
        if choice["index"] != 0 || !delta.is_object()
            || !(delta["role"].is_null() || delta["role"] == "assistant")
            || nonempty(&delta["tool_calls"])
            || nonempty(&delta["function_call"])
            || (nonempty(&delta["reasoning_content"]) && (!reasoning || !delta["reasoning_content"].is_string()))
        {
            return Err("DeepSeek returned a choice outside the text-only profile");
        }
        let content = match &delta["content"] {
            Value::Null => "",
            Value::String(text) => text.as_str(),
            _ => return Err("DeepSeek returned non-text content"),
        };
        match &choice["finish_reason"] {
            Value::Null if payload["usage"].is_null() => text.push_str(content),
            Value::String(reason) if reason == "stop" && content.is_empty() => {
                usage = Some(normalize_usage(&payload["usage"], reasoning)?);
            }
            _ => return Err("DeepSeek did not finish with a complete text answer"),
        }
        Ok(())
    })?;
    decoder.finish()?;
    if !done || text.trim().is_empty() {
        return Err("DeepSeek stream ended without a complete text receipt");
    }
    Ok((text, json!({"id": id, "usage": usage})))
}

fn nonempty(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::String(value) => !value.is_empty(),
        Value::Array(value) => !value.is_empty(),
        _ => true,
    }
}

fn normalize_usage(raw: &Value, reasoning: bool) -> Result<Value, &'static str> {
    let count = |key| raw[key].as_u64().filter(|n| *n <= i32::MAX as u64);
    let invalid = "DeepSeek final usage is incomplete or inconsistent";
    let input = count("prompt_tokens").ok_or(invalid)?;
    let output = count("completion_tokens").ok_or(invalid)?;
    let total = count("total_tokens").ok_or(invalid)?;
    let hit = count("prompt_cache_hit_tokens").ok_or(invalid)?;
    let miss = count("prompt_cache_miss_tokens").ok_or(invalid)?;
    let detail = &raw["prompt_tokens_details"]["cached_tokens"];
    let reasoning_count = &raw["completion_tokens_details"]["reasoning_tokens"];
    let reasoning_tokens = if reasoning_count.is_null() {
        0
    } else {
        reasoning_count.as_u64().filter(|n| *n <= output && (reasoning || *n == 0)).ok_or(invalid)?
    };
    if hit + miss != input || input + output != total
        || (!detail.is_null() && detail.as_u64() != Some(hit))
    {
        return Err(invalid);
    }
    // Preserve the actual vendor evidence while exposing the existing physical
    // ledger's normalized token fields. In particular cached input is included
    // in the prompt total and is billed only once, at its own rate.
    let mut usage = json!({
        "prompt_tokens": input, "completion_tokens": output, "total_tokens": total,
        "prompt_cache_hit_tokens": hit, "prompt_cache_miss_tokens": miss,
        "prompt_tokens_details": {"cached_tokens": hit},
        "completion_tokens_details": {"reasoning_tokens": reasoning_tokens},
        "input_tokens": input, "output_tokens": output,
        "input_tokens_details": {"cached_tokens": hit},
        "output_tokens_details": {"reasoning_tokens": reasoning_tokens},
    });
    if raw["cost"].is_number() {
        usage["cost"] = raw["cost"].clone();
    }
    Ok(usage)
}

#[cfg(test)]
mod tests {
    use super::*;

    const PROGRESS: &str = "data: {\"id\":\"synthetic\",\"choices\":[{\"index\":0,\"delta\":{\"content\":\"hello\"},\"finish_reason\":null}]}\n\n";
    const TERMINAL: &str = "data: {\"id\":\"synthetic\",\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"stop\"}],\"usage\":{\"prompt_tokens\":8,\"completion_tokens\":4,\"total_tokens\":12,\"prompt_cache_hit_tokens\":3,\"prompt_cache_miss_tokens\":5}}\n\n";
    const DONE: &str = "data: [DONE]\n\n";

    #[test]
    fn only_a_complete_text_stream_produces_a_cache_aware_receipt() {
        let wire = format!("{PROGRESS}{TERMINAL}{DONE}");
        let (text, receipt) = receipt(wire.as_bytes(), false).unwrap();
        assert_eq!(text, "hello");
        assert_eq!(receipt["id"], "synthetic");
        assert_eq!(receipt["usage"]["input_tokens_details"]["cached_tokens"], 3);
        assert_eq!(receipt["usage"]["prompt_cache_miss_tokens"], 5);
    }

    #[test]
    fn refuses_terminal_drift_and_unproven_usage() {
        for wire in [
            PROGRESS.to_string(),
            format!("{PROGRESS}{DONE}"),
            format!("{PROGRESS}{TERMINAL}"),
            format!("{PROGRESS}{TERMINAL}{DONE}{PROGRESS}"),
            format!("{PROGRESS}{}{DONE}", TERMINAL.replace("\"synthetic\"", "\"other\"")),
            format!("{PROGRESS}{}{DONE}", TERMINAL.replace("miss_tokens\":5", "miss_tokens\":6")),
            format!("{}{TERMINAL}{DONE}", PROGRESS.replace("\"hello\"", "\"hello\",\"reasoning_content\":\"private\"")),
        ] {
            assert!(receipt(wire.as_bytes(), false).is_err());
        }
    }
}
