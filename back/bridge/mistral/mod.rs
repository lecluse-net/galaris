use rig_core::completion::{CompletionRequest, Reasoning};
use serde_json::{Value, json};

use crate::app::llm::provider_catalog::ProviderProfile;
use crate::modules::Module;

pub(crate) const PROVIDER_PROFILE: ProviderProfile = ProviderProfile {
    adapter: &crate::app::llm::provider_catalog::Management::DEFAULT,
    code: "mistral",
    display_name: "Mistral AI",
    provider_type: "openai_compatible",
    auth_type: "api_key",
    base_url: "https://api.mistral.ai/v1",
    token_url: Some("https://console.mistral.ai/api-keys"),
    documentation_url: "https://docs.mistral.ai/getting-started/quickstart/",
    icon: "air",
    color: "amber-9",
    models_dev_id: Some("mistral"),
    supports_transcription: false,
    aliases: &[],
    capabilities: &["chat", "vision", "embedding"],
    configuration_fields: &[],
    management_key_url: None,
};

pub(crate) const MODULE: Module = Module::new("bridge.mistral");

/// Apply the provider policy to the extra controls supplied with Chat.
pub(crate) fn apply_chat_control(
    request: &mut CompletionRequest,
    field: &str,
    value: &Value,
) -> bool {
    match field {
        "user" | "logit_bias" | "logprobs" | "top_logprobs" | "stream_options" | "seed" => {
            true
        }
        "parallel_tool_calls" if request.tools.is_empty() => true,
        "presence_penalty" | "frequency_penalty" | "stop" | "parallel_tool_calls" => {
            set_control(request, field, value.clone());
            true
        }
        _ => false,
    }
}

/// Keep Galaris's established two-level effort policy instead of sending
/// intermediate grades that Rig can reject for this provider.
pub(crate) fn adapt_chat_request(request: &mut CompletionRequest) {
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
