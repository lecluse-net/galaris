//! The exact OpenRouter Responses profile of the ordinary internal text Chat.
//! Inputs are public conversation text only. No handles, tool declarations or
//! provider reasoning items can be sent in a later round.

use serde_json::{Value, json};

use crate::responses::{decode_complete_tool_free_sse, standalone_final_answer};

pub(crate) const CATALOG: &str = "openrouter";
pub(super) const HOST: &str = "openrouter.ai";
pub(super) const BASE_PATH: &str = "/api/v1";
pub(crate) const MODEL: &str = "deepseek/deepseek-v4.1-flash-1017";
pub(crate) const EFFORT: &str = "low";

pub(crate) fn qualified(model: &str, effort: Option<&str>) -> bool {
    model == MODEL && effort == Some(EFFORT)
}

pub(crate) fn body(history: &Value, instructions: &str) -> Option<Value> {
    let (system, public) = history.as_array()?.split_first()?;
    if system != &json!({"role":"system","content":instructions})
        || public.last()?["role"] != "user"
    {
        return None;
    }
    let input = public
        .iter()
        .map(|message| {
            if message.as_object()?.len() != 2 {
                return None;
            }
            let content = message["content"].as_str()?;
            match message["role"].as_str()? {
                "user" => Some(json!({"role":"user","content":content})),
                "assistant" => Some(json!({"role":"assistant","content":content})),
                _ => None,
            }
        })
        .collect::<Option<Vec<_>>>()?;
    Some(json!({
        "model":MODEL, "instructions":instructions, "input":input,
        "stream":true, "store":false, "temperature":0.0, "reasoning":{"effort":EFFORT},
    }))
}

fn amount(value: &Value) -> Option<f64> {
    value
        .as_f64()
        .or_else(|| {
            value
                .as_str()
                .and_then(|value| value.trim().parse::<f64>().ok())
        })
        .filter(|value| value.is_finite() && *value >= 0.0)
}

fn count(value: &Value) -> Option<i64> {
    amount(value)
        .filter(|n| n.fract() == 0.0 && *n <= f64::from(i32::MAX))
        .map(|n| n as i64)
}

pub(super) fn receipt(stream: &[u8]) -> Result<(String, Value), &'static str> {
    let (_, terminal) = decode_complete_tool_free_sse(stream)?;
    let (answer, _) = standalone_final_answer(&terminal)?;
    Ok((answer, accounting_receipt(&terminal)?))
}

pub(super) fn accounting_receipt(terminal: &Value) -> Result<Value, &'static str> {
    if terminal["model"] != MODEL
        || (!terminal["reasoning"]["effort"].is_null() && terminal["reasoning"]["effort"] != EFFORT)
    {
        return Err("OpenRouter returned a different model or effort");
    }
    Ok(json!({"id":terminal["id"], "usage":normalize_usage(&terminal["usage"])}))
}

pub(crate) fn normalize_usage(raw: &Value) -> Value {
    let mut usage = json!({});
    for (field, alias) in [
        ("input_tokens", "prompt_tokens"),
        ("output_tokens", "completion_tokens"),
        ("total_tokens", "total_tokens"),
    ] {
        if let Some(value) = count(&raw[field]).or_else(|| count(&raw[alias])) {
            usage[field] = json!(value);
        }
    }
    for (field, alias, key, flat) in [
        (
            "input_tokens_details",
            "prompt_tokens_details",
            "cached_tokens",
            "cache_read_tokens",
        ),
        (
            "input_tokens_details",
            "prompt_tokens_details",
            "cache_write_tokens",
            "cache_write_tokens",
        ),
        (
            "output_tokens_details",
            "completion_tokens_details",
            "reasoning_tokens",
            "reasoning_tokens",
        ),
    ] {
        if let Some(value) = count(&raw[field][key])
            .or_else(|| count(&raw[alias][key]))
            .or_else(|| count(&raw[flat]))
        {
            usage[field][key] = json!(value);
        }
    }
    // The charge shown to the customer outranks the upstream-only amount.
    // Preserve the latter when present, as in the owner provider accounting.
    let upstream = amount(&raw["cost_details"]["upstream_inference_cost"]);
    if let Some(value) = upstream {
        usage["cost_details"] = json!({"upstream_inference_cost":value});
    }
    if let Some(value) = amount(&raw["cost"]).or(upstream) {
        usage["cost"] = json!(value);
    }
    usage
}
