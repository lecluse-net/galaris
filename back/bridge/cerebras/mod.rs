use rig_core::{
    completion::{CompletionRequest, Effort, Reasoning},
    providers::openai::wire::Dialect,
};
use serde_json::Value;

use crate::app::llm::provider_catalog::ProviderProfile;
use crate::modules::Module;

pub(crate) const PROVIDER_PROFILE: ProviderProfile = ProviderProfile {
    adapter: &crate::app::llm::provider_catalog::Management::DEFAULT,
    code: "cerebras",
    display_name: "Cerebras",
    provider_type: "openai_compatible",
    auth_type: "api_key",
    base_url: "https://api.cerebras.ai/v1",
    token_url: Some("https://cloud.cerebras.ai/platform/"),
    documentation_url: "https://inference-docs.cerebras.ai/quickstart",
    icon: "memory",
    color: "cyan-9",
    models_dev_id: Some("cerebras"),
    supports_transcription: false,
    aliases: &[],
    capabilities: &["chat"],
    configuration_fields: &[],
    management_key_url: None,
};

pub(crate) const MODULE: Module = Module::new("bridge.cerebras");

pub(crate) const CHAT_DIALECT: Dialect = Dialect::gateway("cerebras", "", "CEREBRAS_API_KEY");

pub(crate) const IGNORED_CHAT_FIELDS: &[&str] = &["logit_bias", "user"];

/// The Python bridge's model policy runs before the OpenAI-shaped wire. Rig's
/// generic gateway cannot encode these typed options on this provider.
pub(crate) fn adapt_chat_request(model: Option<&str>, request: &mut CompletionRequest) {
    let model = model.unwrap_or_default().to_ascii_lowercase();
    let effort = match request.options.reasoning.take() {
        Some(reasoning) if model.starts_with("gpt-oss") => match reasoning {
            Reasoning::Off | Reasoning::Effort(Effort::Minimal | Effort::Low) => Some("low"),
            Reasoning::Effort(Effort::Medium) => Some("medium"),
            Reasoning::Effort(Effort::High | Effort::XHigh | Effort::Max) => Some("high"),
            _ => None,
        },
        Some(Reasoning::Off) if model.starts_with("zai") => Some("none"),
        _ => None,
    };

    let top_p = request.options.top_p.take();
    let seed = request.options.seed.take();
    if (effort.is_some() || top_p.is_some() || seed.is_some())
        && request.additional_params.is_none()
    {
        request.additional_params = Some(Value::Object(Default::default()));
    }
    if let Some(fields) = request
        .additional_params
        .as_mut()
        .and_then(Value::as_object_mut)
    {
        for field in IGNORED_CHAT_FIELDS
            .iter()
            .copied()
            .chain(["reasoning", "reasoning_effort"])
        {
            fields.remove(field);
        }
        if let Some(effort) = effort {
            fields.insert("reasoning_effort".into(), Value::from(effort));
        }
        if let Some(top_p) = top_p {
            fields.insert("top_p".into(), Value::from(top_p));
        }
        if let Some(seed) = seed {
            fields.insert("seed".into(), Value::from(seed));
        }
    }
}

#[cfg(test)]
mod tests;

pub(crate) mod llm;
