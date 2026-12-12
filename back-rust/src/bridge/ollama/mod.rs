use crate::modules::Module;

pub(crate) const MODULE: Module = Module::new("bridge.ollama");

use rig_core::completion::CompletionRequest;
use serde_json::{Map, Value, json};

/// Ollama serves the OpenAI Chat API at /v1. Its controls differ from the
/// native /api/chat "think" option, including the explicit "none" effort.
pub(crate) fn adapt_chat(
    request: &mut CompletionRequest,
    controls: &mut Map<String, Value>,
) -> Result<(), &'static str> {
    let nested = controls
        .remove("reasoning")
        .and_then(|mut value| value.as_object_mut()?.remove("effort"));
    let effort = controls.remove("reasoning_effort").or(nested);
    let mut fields = Map::new();
    if let Some(value) = effort.filter(|v| !v.is_null()) {
        let mapped = match value.as_str() {
            Some("none") => "none",
            Some("low" | "minimal") => "low",
            Some("medium") => "medium",
            Some("high" | "xhigh" | "max") => "high",
            _ => return Err("Unsupported reasoning effort"),
        };
        fields.insert("reasoning_effort".into(), json!(mapped));
    }
    request.temperature = request.temperature.map(|v| v.clamp(0.0, 2.0));
    if let Some(top_p) = request.options.top_p.take() {
        fields.insert("top_p".into(), json!(top_p));
    }
    for (field, value) in std::mem::take(controls) {
        match field.as_str() {
            "user" | "stop" | "stream_options" | "seed" | "logit_bias" | "logprobs"
            | "top_logprobs" | "presence_penalty" | "frequency_penalty" => {
                fields.insert(field, value);
            }
            "parallel_tool_calls"
            | "thinking"
            | "metadata"
            | "store"
            | "truncation"
            | "service_tier"
            | "prediction"
            | "verbosity"
            | "prompt_cache_key"
            | "prompt_cache_retention"
            | "prompt_cache_options"
            | "cache_control"
            | "background"
            | "context_management"
            | "safety_identifier" => {}
            _ => return Err("The requested model parameter is unsupported"),
        }
    }
    if !fields.is_empty() {
        request.additional_params = Some(Value::Object(fields));
    }
    Ok(())
}
