use rig_core::{
    completion::{CompletionRequest, Reasoning},
    providers::openai::OpenAIConfig,
};
use serde_json::{Map, Value, json};

use crate::app::llm::provider_catalog::ProviderProfile;
use crate::modules::Module;

pub(crate) const PROVIDER_PROFILE: ProviderProfile = ProviderProfile {
    adapter: &crate::app::llm::provider_catalog::Management::DEFAULT,
    code: "nvidia",
    display_name: "NVIDIA NIM",
    provider_type: "openai_compatible",
    auth_type: "api_key",
    base_url: "https://integrate.api.nvidia.com/v1",
    token_url: Some("https://build.nvidia.com/"),
    documentation_url: "https://docs.api.nvidia.com/nim/reference/llm-apis",
    icon: "developer_board",
    color: "light-green-9",
    models_dev_id: Some("nvidia"),
    supports_transcription: false,
    aliases: &[],
    capabilities: &["chat"],
    configuration_fields: &[],
    management_key_url: None,
};

pub(crate) const MODULE: Module = Module::new("bridge.nvidia");

pub(crate) fn configure(mut config: OpenAIConfig) -> OpenAIConfig {
    config.dialect.quirks.supports_tools = true;
    config.dialect.quirks.supports_response_format = true;
    config.dialect.quirks.stream_include_usage = true;
    config.with_system_instructions_as_messages()
}

pub(crate) fn normalize_reasoning(
    responses: bool,
    controls: &mut Map<String, Value>,
    request: &mut CompletionRequest,
) {
    let nested = controls
        .remove("reasoning")
        .and_then(|mut value| value.as_object_mut()?.remove("effort"));
    let flat = controls.remove("reasoning_effort");
    match flat.as_ref().or(nested.as_ref()) {
        Some(Value::Null) if responses => {
            // A null override disables mapping, but the Responses policy still
            // keeps the original nested effort. Chat has no such envelope.
            if let Some(effort) = nested {
                set_control(request, "reasoning", json!({"effort":effort}));
            }
        }
        None | Some(Value::Null) => {}
        Some(effort) => {
            controls.insert("reasoning_effort".into(), effort.clone());
        }
    }
}

pub(crate) fn apply_control(
    request: &mut CompletionRequest,
    responses: bool,
    field: &str,
    value: &Value,
) -> bool {
    match (responses, field) {
        (_, "parallel_tool_calls") if request.tools.is_empty() => {}
        (_, "parallel_tool_calls" | "top_logprobs")
        | (
            false,
            "stop" | "presence_penalty" | "frequency_penalty" | "stream_options" | "seed"
            | "logit_bias" | "logprobs",
        )
        | (true, "truncation") => set_control(request, field, value.clone()),
        (
            true,
            "stop" | "presence_penalty" | "frequency_penalty" | "stream_options" | "seed"
            | "logit_bias" | "logprobs",
        )
        | (false, "truncation")
        | (
            _,
            "user"
            | "thinking"
            | "store"
            | "metadata"
            | "service_tier"
            | "prediction"
            | "verbosity"
            | "prompt_cache_key"
            | "prompt_cache_retention"
            | "prompt_cache_options"
            | "cache_control"
            | "background"
            | "context_management"
            | "safety_identifier",
        ) => {}
        _ => return false,
    }
    true
}

pub(crate) fn adapt_request(responses: bool, request: &mut CompletionRequest) {
    // NIM deployments have different sampling ranges. The selected model owns the ceiling.
    request.temperature = request.temperature.map(|value| value.max(0.0));
    let effort = match request.options.reasoning.take() {
        Some(Reasoning::Off) => Some("none"),
        Some(Reasoning::Effort(effort)) => Some(effort.as_str()),
        _ => None,
    };
    if let Some(effort) = effort {
        if responses {
            set_control(request, "reasoning", json!({"effort":effort}));
        } else {
            set_control(request, "reasoning_effort", json!(effort));
        }
    }
    if let Some(top_p) = request.options.top_p.take() {
        set_control(request, "top_p", json!(top_p));
    }
}

fn set_control(request: &mut CompletionRequest, field: &str, value: Value) {
    if let Some(fields) = request
        .additional_params
        .get_or_insert_with(|| Value::Object(Map::new()))
        .as_object_mut()
    {
        fields.insert(field.into(), value);
    }
}

pub(crate) mod llm;
