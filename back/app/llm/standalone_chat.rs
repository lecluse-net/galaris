//! Complete, tool-free receipts from qualified standalone Chat providers.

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

enum CompatiblePhase {
    Text,
    Stopped,
    Metered(Value),
    Done(Value),
}

/// One OpenAI-compatible choice, exact model and request identity, metering
/// on the stop choice or in a usage-only tail, and an actual [DONE]. Each
/// provider owns its usage semantics.
pub(super) fn compatible_receipt(
    stream: &[u8],
    model: &str,
    normalize: impl Fn(&Value) -> Result<Value, &'static str>,
) -> Result<(String, Value), &'static str> {
    compatible_text_receipt(stream, model, normalize, false)
}

fn compatible_text_receipt(
    stream: &[u8],
    model: &str,
    normalize: impl Fn(&Value) -> Result<Value, &'static str>,
    require_disabled_thinking: bool,
) -> Result<(String, Value), &'static str> {
    use CompatiblePhase::{Done, Metered, Stopped, Text};

    let mut decoder = Decoder::default();
    let mut phase = Text;
    let mut id = String::new();
    let mut text = String::new();
    decoder.push(stream, |data, _| {
        if matches!(phase, Done(_)) {
            return Err("data followed the completed Chat stream");
        }
        let data = std::str::from_utf8(data).map_err(|_| "invalid Chat stream data")?;
        if data.trim() == "[DONE]" {
            let Metered(usage) = std::mem::replace(&mut phase, Stopped) else {
                return Err("Chat stream ended without a final text choice and usage");
            };
            phase = Done(usage);
            return Ok(());
        }
        let payload: Value = serde_json::from_str(data).map_err(|_| "invalid Chat stream event")?;
        if !payload["error"].is_null() {
            return Err("the provider reported a Chat stream error");
        }
        if payload["model"] != model || payload["object"] != "chat.completion.chunk" {
            return Err("Chat stream does not match the admitted model or wire");
        }
        let frame_id = payload["id"]
            .as_str()
            .filter(|id| !id.is_empty())
            .ok_or("Chat stream omitted its request identifier")?;
        if id.is_empty() {
            id = frame_id.to_owned();
        } else if id != frame_id {
            return Err("Chat changed its request identifier");
        }
        let choices = payload["choices"]
            .as_array()
            .ok_or("invalid Chat choices")?
            .as_slice();
        match (&phase, choices) {
            (Text, [choice]) => {
                let delta = &choice["delta"];
                if choice["index"] != 0
                    || !delta.is_object()
                    || !(delta["role"].is_null() || delta["role"] == "assistant")
                    || ["tool_calls", "function_call", "refusal", "audio"]
                        .into_iter()
                        .any(|key| nonempty(&delta[key]))
                    || (require_disabled_thinking
                        && (nonempty(&delta["reasoning_content"]) || nonempty(&delta["reasoning"])))
                {
                    return Err("Chat returned a choice outside the text-only profile");
                }
                // Thought summaries/signatures are not response text and
                // never become part of the receipt.
                match &delta["content"] {
                    Value::Null => {}
                    Value::String(fragment) => text.push_str(fragment),
                    _ => return Err("Chat returned non-text content"),
                }
                match &choice["finish_reason"] {
                    Value::Null => {}
                    Value::String(reason) if reason == "stop" => {
                        phase = if payload["usage"].is_null() {
                            Stopped
                        } else {
                            Metered(normalize(&payload["usage"])?)
                        };
                    }
                    _ => return Err("Chat did not finish with a complete text answer"),
                }
            }
            (Stopped, []) => phase = Metered(normalize(&payload["usage"])?),
            _ => return Err("Chat returned unsupported choices or frame order"),
        }
        Ok(())
    })?;
    decoder.finish()?;
    match phase {
        Done(usage) if !text.trim().is_empty() => Ok((text, json!({"id": id, "usage": usage}))),
        _ => Err("Chat omitted a complete text receipt"),
    }
}

pub(super) fn deepseek_text_receipt(stream: &[u8], model: &str) -> Result<(String, Value), &'static str> {
    compatible_text_receipt(stream, model, |raw| normalize_usage(raw, false), true)
}

const ANTHROPIC_USAGE: &str = "Anthropic Chat final usage is incomplete or inconsistent";

fn same_count(fields: &[&Value]) -> Result<Option<u64>, &'static str> {
    let mut known = None;
    for field in fields.iter().filter(|value| !value.is_null()) {
        let value = field
            .as_u64()
            .filter(|count| *count <= i32::MAX as u64)
            .ok_or(ANTHROPIC_USAGE)?;
        if known.replace(value).is_some_and(|prior| value != prior) {
            return Err(ANTHROPIC_USAGE);
        }
    }
    Ok(known)
}

/// The compatibility endpoint supplies OpenAI totals, not the native
/// Messages usage shape. Never infer a cache split from those totals.
pub(super) fn anthropic_compat_usage(raw: &Value) -> Result<Value, &'static str> {
    let input = same_count(&[&raw["prompt_tokens"], &raw["input_tokens"]])?
        .ok_or(ANTHROPIC_USAGE)?;
    let output = same_count(&[&raw["completion_tokens"], &raw["output_tokens"]])?
        .ok_or(ANTHROPIC_USAGE)?;
    let total = same_count(&[&raw["total_tokens"]])?.ok_or(ANTHROPIC_USAGE)?;
    let cached = same_count(&[
        &raw["prompt_tokens_details"]["cached_tokens"],
        &raw["input_tokens_details"]["cached_tokens"],
        &raw["cache_read_tokens"],
    ])?;
    let written = same_count(&[
        &raw["prompt_tokens_details"]["cache_write_tokens"],
        &raw["input_tokens_details"]["cache_write_tokens"],
        &raw["cache_write_tokens"],
    ])?;
    let reasoning = same_count(&[
        &raw["completion_tokens_details"]["reasoning_tokens"],
        &raw["output_tokens_details"]["reasoning_tokens"],
        &raw["reasoning_tokens"],
    ])?;
    if input + output != total
        || cached.unwrap_or(0) + written.unwrap_or(0) > input
        || reasoning.is_some_and(|tokens| tokens > output)
    {
        return Err(ANTHROPIC_USAGE);
    }
    let mut usage = raw.clone();
    usage["input_tokens"] = json!(input);
    usage["output_tokens"] = json!(output);
    for (group, field, value) in [
        ("input_tokens_details", "cached_tokens", cached),
        ("input_tokens_details", "cache_write_tokens", written),
        ("output_tokens_details", "reasoning_tokens", reasoning),
    ] {
        if let Some(value) = value {
            if usage[group].is_null() {
                usage[group] = json!({});
            }
            usage[group]
                .as_object_mut()
                .ok_or(ANTHROPIC_USAGE)?
                .insert(field.into(), json!(value));
        }
    }
    if let Some(amount) = raw["cost"]
        .as_str()
        .and_then(|value| value.trim().parse::<f64>().ok())
        .filter(|value| value.is_finite() && *value >= 0.0)
    {
        usage["cost"] = json!(amount);
    }
    Ok(usage)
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

    #[test]
    fn anthropic_compat_keeps_supplied_accounting_without_inventing_a_cache_split() {
        let totals = json!({"prompt_tokens":12,"completion_tokens":3,"total_tokens":15,
            "prompt_tokens_details":{}, "completion_tokens_details":{}});
        let usage = anthropic_compat_usage(&totals).unwrap();
        assert_eq!(usage["input_tokens"], 12);
        assert_eq!(usage["output_tokens"], 3);
        assert_eq!(usage["prompt_tokens_details"], json!({}));
        assert!(usage.get("input_tokens_details").is_none());
        let explicit = json!({"prompt_tokens":12,"completion_tokens":3,"total_tokens":15,
            "prompt_tokens_details":{"cache_write_tokens":2}, "cache_read_tokens":3,
            "reasoning_tokens":1,"cost":"0.001"});
        let usage = anthropic_compat_usage(&explicit).unwrap();
        assert_eq!(usage["cost"], 0.001);
        assert_eq!(usage["input_tokens_details"], json!({"cached_tokens":3,"cache_write_tokens":2}));
        assert_eq!(usage["output_tokens_details"], json!({"reasoning_tokens":1}));
        let mut contradictory = explicit;
        contradictory["input_tokens_details"] = json!({"cached_tokens":2});
        assert!(anthropic_compat_usage(&contradictory).is_err());
    }
}
