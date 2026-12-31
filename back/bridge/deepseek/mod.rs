use crate::app::llm::provider_catalog::ProviderProfile;
use crate::modules::Module;

pub(crate) const PROVIDER_PROFILE: ProviderProfile = ProviderProfile {
    adapter: &llm::PROVIDER_MANAGEMENT,
    code: "deepseek",
    display_name: "DeepSeek",
    provider_type: "openai_compatible",
    auth_type: "api_key",
    base_url: "https://api.deepseek.com/v1",
    token_url: Some("https://platform.deepseek.com/api_keys"),
    documentation_url: "https://api-docs.deepseek.com/",
    icon: "travel_explore",
    color: "blue",
    models_dev_id: Some("deepseek"),
    supports_transcription: false,
    aliases: &[],
    capabilities: &["chat"],
    configuration_fields: &[],
    management_key_url: None,
};

pub(crate) const MODULE: Module = Module::new("bridge.deepseek");

use rig_core::{completion::CompletionRequest, message::ToolChoice};
use serde_json::{Map, Value, json};

pub(crate) fn adjustable(model: Option<&str>) -> bool {
    model.is_some_and(|id| id.starts_with("deepseek-v4-"))
}

/// DeepSeek V4 thinks by default. R1 and Reasoner cannot disable thinking.
/// A missing effort leaves the upstream default intact on both endpoints.
pub(crate) fn adapt(
    model: Option<&str>,
    responses: bool,
    request: &mut CompletionRequest,
    controls: &mut Map<String, Value>,
) -> Result<(), &'static str> {
    let nested = controls
        .remove("reasoning")
        .and_then(|mut value| value.as_object_mut()?.remove("effort"));
    let flat = controls.remove("reasoning_effort");
    let thinking = controls.remove("thinking");
    let effort = if adjustable(model) {
        match flat.as_ref().or(nested.as_ref()) {
            None | Some(Value::Null)
                if thinking.as_ref().is_some_and(|v| v["type"] == "disabled") =>
            {
                Some("none")
            }
            None | Some(Value::Null) => None,
            Some(value) => Some(match value.as_str() {
                Some("none") => "none",
                Some("minimal" | "low") => "low",
                Some("medium" | "high") => "high",
                Some("xhigh" | "max") => "max",
                _ => return Err("Unsupported reasoning effort"),
            }),
        }
    } else {
        None
    };
    let active = model
        .is_some_and(|id| id == "deepseek-reasoner" || id == "r1" || id.starts_with("deepseek-r1"))
        || (adjustable(model) && effort != Some("none"));
    // Chat Completions rejects a forced choice while thinking. Merely
    // declaring tools is valid. Responses has its own tool-choice contract.
    if active
        && adjustable(model)
        && !responses
        && matches!(
            request.tool_choice.as_ref(),
            Some(ToolChoice::Required | ToolChoice::Specific { .. })
        )
    {
        return Err("DeepSeek does not support forced tool choice while reasoning");
    }
    let mut fields = Map::new();
    if let Some(effort) = effort {
        if responses {
            fields.insert("reasoning".into(), json!({"effort":effort}));
        } else if effort == "none" {
            fields.insert("thinking".into(), json!({"type":"disabled"}));
        } else {
            fields.insert("thinking".into(), json!({"type":"enabled"}));
            fields.insert("reasoning_effort".into(), json!(effort));
        }
    }
    if responses
        && adjustable(model)
        && effort.is_none()
        && let Some(raw) = nested
    {
        fields.insert("reasoning".into(), json!({"effort":raw}));
    }
    let top_p = request.options.top_p.take();
    if active {
        request.temperature = None;
    } else {
        request.temperature = request.temperature.map(|v| v.clamp(0.0, 2.0));
        if let Some(top_p) = top_p {
            fields.insert("top_p".into(), json!(top_p));
        }
    }
    controls.retain(|key, value| {
        match key.as_str() {
            "parallel_tool_calls" if responses && !request.tools.is_empty() => {}
            "stop" | "stream_options" if !responses => {}
            "presence_penalty" | "frequency_penalty" | "logprobs" | "top_logprobs"
                if !responses && !active => {}
            "parallel_tool_calls"
            | "stop"
            | "stream_options"
            | "presence_penalty"
            | "frequency_penalty"
            | "logprobs"
            | "top_logprobs"
            | "seed"
            | "logit_bias"
            | "user"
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
            | "safety_identifier" => return false,
            _ => return true,
        }
        fields.insert(key.clone(), value.take());
        false
    });
    if !fields.is_empty() {
        request.additional_params = Some(Value::Object(fields));
    }
    Ok(())
}

pub(crate) mod llm;

pub(crate) mod catalog;
