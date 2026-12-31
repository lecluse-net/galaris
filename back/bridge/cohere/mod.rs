use rig_core::{
    completion::{CompletionRequest, Reasoning},
    providers::openai::wire::{COHERE, Dialect},
};
use serde_json::{Value, json};

use crate::app::llm::provider_catalog::ProviderProfile;
use crate::modules::Module;

pub(crate) const PROVIDER_PROFILE: ProviderProfile = ProviderProfile {
    adapter: &crate::app::llm::provider_catalog::Management::DEFAULT,
    code: "cohere",
    display_name: "Cohere",
    provider_type: "openai_compatible",
    auth_type: "api_key",
    base_url: "https://api.cohere.com/compatibility/v1",
    token_url: Some("https://dashboard.cohere.com/api-keys"),
    documentation_url: "https://docs.cohere.com/docs/compatibility-api",
    icon: "language",
    color: "green-7",
    models_dev_id: Some("cohere"),
    supports_transcription: false,
    aliases: &[],
    capabilities: &["chat", "embedding"],
    configuration_fields: &[],
    management_key_url: None,
};

pub(crate) const MODULE: Module = Module::new("bridge.cohere");

/// Cohere's Compatibility API does not accept OpenAI's usage request flag.
/// Rig still reads usage when it is present in the provider's final frame.
pub(crate) const CHAT_DIALECT: Dialect = Dialect {
    quirks: COHERE.quirks.without_stream_usage(),
    ..COHERE
};

pub(crate) fn supports_reasoning(model: Option<&str>) -> bool {
    // Keep the Python Cohere SDK profile's case-sensitive model-name rule.
    model.is_some_and(|model| model.contains("reasoning"))
}

pub(crate) fn apply_chat_control(
    request: &mut CompletionRequest,
    field: &str,
    value: &Value,
) -> bool {
    match field {
        "parallel_tool_calls"
        | "stream_options"
        | "user"
        | "logit_bias"
        | "logprobs"
        | "top_logprobs" => true,
        "presence_penalty" | "frequency_penalty" | "stop" => {
            set_control(request, field, value.clone());
            true
        }
        _ => false,
    }
}

pub(crate) fn adapt_chat_request(request: &mut CompletionRequest) {
    // This wire takes a flat effort. The SDK profile only accepts none/high.
    let effort = match request.options.reasoning.take() {
        Some(Reasoning::Off) => Some("none"),
        Some(Reasoning::Effort(_)) => Some("high"),
        _ => None,
    };
    if let Some(effort) = effort {
        set_control(request, "reasoning_effort", json!(effort));
    }
}

fn set_control(request: &mut CompletionRequest, field: &str, value: Value) {
    if let Some(fields) = request
        .additional_params
        .get_or_insert_with(|| Value::Object(Default::default()))
        .as_object_mut()
    {
        fields.insert(field.into(), value);
    }
}

pub(crate) mod llm;
