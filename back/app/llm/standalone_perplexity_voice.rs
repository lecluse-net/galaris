//! Tool-free receipts from one direct model on the Perplexity Agent API.

use serde_json::{Map, Value, json};

use crate::responses::{decode_complete_tool_free_sse, standalone_final_answer};

pub(super) fn body(model: &str, history: &Value) -> Option<Value> {
    let (system, turns) = history.as_array()?.split_first()?;
    let instructions = system["content"].as_str().filter(|_| system["role"] == "system")?;
    let input = turns.iter().map(|message| {
        let role = message["role"].as_str().filter(|role| matches!(*role, "user" | "assistant"))?;
        Some(json!({"type":"message", "role":role, "content":message["content"].as_str()?}))
    }).collect::<Option<Vec<_>>>()?;
    if input.last()?["role"] != "user" { return None; }
    // Omission can enable Perplexity's default search. The direct wire has
    // no tools, effort preset, model list, or remote conversation handle.
    Some(json!({"model":model, "instructions":instructions, "input":input,
        "stream":true, "store":false, "tools":[]}))
}

fn empty_detail(value: &Value) -> bool {
    value.is_null() || value.as_object().is_some_and(Map::is_empty)
}

fn zero_amount(value: &Value) -> bool {
    value.is_null() || value.as_f64() == Some(0.0)
}

fn normalized_usage(raw: &Value) -> Result<Value, &'static str> {
    let cost = &raw["cost"];
    if !empty_detail(&raw["tool_calls_details"]) || !empty_detail(&cost["tool_calls_cost_details"])
        || !zero_amount(&cost["tool_calls_cost"])
    {
        return Err("Perplexity returned tool use outside the Voice profile");
    }
    let mut usage = Map::new();
    for key in ["input_tokens", "output_tokens", "total_tokens"] {
        if raw[key].as_u64().is_some() {
            usage.insert(key.into(), raw[key].clone());
        }
    }
    if !cost.is_null() {
        if cost["currency"] != "USD" {
            return Err("Perplexity returned unexpected Voice cost currency");
        }
        if !cost["total_cost"].is_null() {
            let amount = cost["total_cost"].as_f64().filter(|n| n.is_finite() && *n >= 0.0)
                .ok_or("Perplexity returned invalid Voice cost")?;
            usage.insert("cost".into(), amount.into());
        }
    }
    let input = &raw["input_tokens_details"];
    let mut details = Map::new();
    if let Some(read) = input["cache_read_input_tokens"].as_u64().or_else(|| input["cached_tokens"].as_u64()) {
        details.insert("cached_tokens".into(), read.into());
    }
    if let Some(write) = input["cache_creation_input_tokens"].as_u64() {
        details.insert("cache_write_tokens".into(), write.into());
    }
    if !details.is_empty() {
        usage.insert("input_tokens_details".into(), Value::Object(details));
    }
    if let Some(reasoning) = raw["output_tokens_details"]["reasoning_tokens"].as_u64() {
        usage.insert("output_tokens_details".into(), json!({"reasoning_tokens": reasoning}));
    }
    Ok(Value::Object(usage))
}

pub(super) fn receipt(stream: &[u8], model: &str) -> Result<(String, Value), &'static str> {
    let (_, terminal) = decode_complete_tool_free_sse(stream)?;
    if terminal["model"] != model || !terminal["error"].is_null() {
        return Err("Perplexity terminal does not match the admitted Voice model");
    }
    let (answer, mut receipt) = standalone_final_answer(&terminal)?;
    receipt["usage"] = normalized_usage(&terminal["usage"])?;
    Ok((answer, receipt))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn projects_only_public_turns_as_agent_api_message_items() {
        let history = json!([
            {"role":"system", "content":"Speak plainly"},
            {"role":"user", "content":"My first question"},
            {"role":"assistant", "content":"The first answer"},
            {"role":"user", "content":"And tomorrow?"},
        ]);
        let wire = body("openai/gpt-5.6-luna", &history).unwrap();
        assert_eq!(wire["instructions"], "Speak plainly");
        assert_eq!(wire["input"], json!([
            {"type":"message", "role":"user", "content":"My first question"},
            {"type":"message", "role":"assistant", "content":"The first answer"},
            {"type":"message", "role":"user", "content":"And tomorrow?"},
        ]));
        assert_eq!(wire["tools"], json!([]));
        let mut unqualified = history;
        unqualified[2]["role"] = json!("tool");
        assert!(body("openai/gpt-5.6-luna", &unqualified).is_none());
    }

    #[test]
    fn normalizes_direct_model_cost_without_accepting_tool_use() {
        let usage = json!({
            "input_tokens": 9, "output_tokens": 6, "total_tokens": 15,
            "input_tokens_details": {"cache_read_input_tokens": 3, "cache_creation_input_tokens": 1},
            "output_tokens_details": {"reasoning_tokens": 2},
            "cost": {"currency": "USD", "total_cost": 0.00023, "tool_calls_cost": 0},
            "tool_calls_details": {},
        });
        assert_eq!(normalized_usage(&usage), Ok(json!({
            "input_tokens": 9, "output_tokens": 6, "total_tokens": 15,
            "input_tokens_details": {"cached_tokens": 3, "cache_write_tokens": 1},
            "output_tokens_details": {"reasoning_tokens": 2}, "cost": 0.00023,
        })));
        for (detail, cost) in [(json!({"search_web":{"invocation":1}}), json!(0)), (json!({}), json!(0.01))] {
            let mut out_of_scope = usage.clone();
            out_of_scope["tool_calls_details"] = detail;
            out_of_scope["cost"]["tool_calls_cost"] = cost;
            assert!(normalized_usage(&out_of_scope).is_err());
        }
    }
}
