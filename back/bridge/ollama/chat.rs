use rig_core::{
    DynModel, completion::CompletionRequest, operation::Completion,
    providers::{ollama::OllamaConfig, openai::wire},
};
use rig_reqwest::ReqwestClient;
use serde_json::{Map, Value, json};

/// Ollama serves the OpenAI Chat API at /v1. Its controls differ from the
/// native /api/chat "think" option, including the explicit "none" effort.
pub(super) fn adapt_chat(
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


pub(super) fn connect(
    base: &str,
    key: String,
    model: String,
    transport: ReqwestClient,
) -> (DynModel<Completion>, wire::Chat) {
    let model = OllamaConfig::new()
        .with_base_url(super::endpoint::root(base))
        .with_api_key(key)
        .connect(transport)
        .completion(model);
    let chat = model.wire.clone();
    (model.erase(), chat)
}
