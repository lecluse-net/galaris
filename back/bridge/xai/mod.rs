use rig_core::completion::CompletionRequest;
use serde_json::{Map, Value, json};

use crate::app::llm::provider_catalog::ProviderProfile;
use crate::modules::Module;

pub(crate) const PROVIDER_PROFILE: ProviderProfile = ProviderProfile {
    adapter: &crate::app::llm::provider_catalog::Management::DEFAULT,
    code: "xai",
    display_name: "xAI",
    provider_type: "openai_compatible",
    auth_type: "api_key",
    base_url: "https://api.x.ai/v1",
    token_url: Some("https://console.x.ai/team/default/api-keys"),
    documentation_url: "https://docs.x.ai/docs/overview",
    icon: "close",
    color: "grey-9",
    models_dev_id: Some("xai"),
    supports_transcription: false,
    aliases: &[],
    capabilities: &["chat"],
    configuration_fields: &[],
    management_key_url: None,
};

pub(crate) const MODULE: Module = Module::new("bridge.xai");

// Preserve the exact legacy aliases. The native API supports xhigh on
// Grok 4.6 and 4.7 even though it was absent in the old Python profile.
fn efforts(model: &str) -> &'static [&'static str] {
    match model {
        "grok-3"
        | "grok-4.3"
        | "grok-4.3-latest"
        | "grok-latest"
        | "grok-4-0709"
        | "grok-4-fast-reasoning"
        | "grok-4-fast-non-reasoning"
        | "grok-4-1-fast-reasoning"
        | "grok-4-1-fast-non-reasoning" => &["none", "low", "medium", "high"],
        "grok-3-mini" | "grok-3-mini-fast" => &["none", "low", "high"],
        "grok-4.6" | "grok-4.7" => &["low", "medium", "high", "xhigh"],
        "grok-4.5" | "grok-4.5-latest" | "grok-build-latest" => {
            &["low", "medium", "high"]
        }
        name if name.starts_with("grok-3-mini") => &["low", "high"],
        _ => &[],
    }
}

pub(crate) fn supports_reasoning(model: Option<&str>) -> bool {
    !efforts(model.unwrap_or_default()).is_empty()
}

fn map_effort(
    supported: &[&str],
    value: Option<&Value>,
) -> Result<Option<&'static str>, &'static str> {
    let Some(value) = value.filter(|v| !v.is_null() && !supported.is_empty()) else {
        return Ok(None);
    };
    Ok(Some(match value.as_str() {
        Some("none") if supported.contains(&"none") => "none",
        Some("none" | "minimal" | "low") => "low",
        Some("medium") if supported.contains(&"medium") => "medium",
        Some("xhigh" | "max") if supported.contains(&"xhigh") => "xhigh",
        Some("medium" | "high" | "xhigh" | "max") => "high",
        _ => return Err("Unsupported reasoning effort"),
    }))
}

pub(crate) fn adapt(
    model: Option<&str>,
    responses: bool,
    request: &mut CompletionRequest,
    controls: &mut Map<String, Value>,
) -> Result<(), &'static str> {
    let supported = efforts(model.unwrap_or_default());
    let mut reasoning = controls
        .remove("reasoning")
        .and_then(|value| match value {
            Value::Object(object) => Some(object),
            _ => None,
        })
        .unwrap_or_default();
    let flat = controls.remove("reasoning_effort");
    let effort = map_effort(supported, flat.as_ref().or_else(|| reasoning.get("effort")))?;
    let active = effort.map_or(!supported.is_empty() && !supported.contains(&"none"), |v| {
        v != "none"
    });
    request.temperature = request.temperature.map(|value| value.clamp(0.0, 2.0));
    let mut params = Map::new();
    if let Some(top_p) = request.options.top_p.take() {
        params.insert("top_p".into(), json!(top_p));
    }
    if responses {
        params.insert("store".into(), Value::Bool(false));
        if !supported.is_empty() {
            reasoning.retain(|name, _| matches!(name.as_str(), "effort" | "summary"));
            if let Some(effort) = effort {
                reasoning.insert("effort".into(), json!(effort));
            }
            if !reasoning.is_empty() {
                params.insert("reasoning".into(), Value::Object(reasoning));
            }
        }
    } else if let Some(effort) = effort {
        params.insert("reasoning_effort".into(), json!(effort));
    }
    for (field, value) in std::mem::take(controls) {
        let forward = match field.as_str() {
            "user" | "top_logprobs" => true,
            "parallel_tool_calls" => !request.tools.is_empty(),
            "seed" | "logit_bias" | "logprobs" | "stream_options" => !responses,
            "stop" | "presence_penalty" | "frequency_penalty" => !responses && !active,
            "metadata" | "truncation" => responses,
            // The internal Responses transport always forces store=false.
            "store"
            | "thinking"
            | "service_tier"
            | "prediction"
            | "verbosity"
            | "prompt_cache_key"
            | "prompt_cache_retention"
            | "prompt_cache_options"
            | "cache_control"
            | "background"
            | "context_management"
            | "safety_identifier" => false,
            _ => return Err("The requested model parameter is unsupported"),
        };
        if forward {
            params.insert(field, value);
        }
    }
    if !params.is_empty() {
        request.additional_params = Some(Value::Object(params));
    }
    Ok(())
}

pub(crate) fn prepare_compact(body: &mut Map<String, Value>) {
    let Some(instructions) = body
        .remove("instructions")
        .filter(|v| v.as_str().is_some_and(|s| !s.is_empty()))
    else {
        return;
    };
    let mut items = vec![json!({"role":"system","content":instructions})];
    // Compact admission already validates input. Preserve opaque history unmodified.
    match body.remove("input") {
        Some(Value::Array(history)) => items.extend(history),
        Some(Value::String(text)) => items.push(json!({"role":"user","content":text})),
        _ => {}
    }
    body.insert("input".into(), Value::Array(items));
}

pub(crate) mod llm;
