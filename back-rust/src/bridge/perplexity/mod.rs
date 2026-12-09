use std::{borrow::Cow, sync::Arc};

use rig_core::{
    completion::{CompletionRequest, Reasoning},
    message::{AssistantContent, Message},
    providers::openai::OpenAIConfig,
};
use serde_json::{Map, Value, json};

use crate::app::llm::provider_catalog::ProviderProfile;
use crate::modules::Module;

pub(crate) const PROVIDER_PROFILE: ProviderProfile = ProviderProfile {
    code: "perplexity",
    display_name: "Perplexity",
    provider_type: "openai_compatible",
    auth_type: "api_key",
    base_url: "https://api.perplexity.ai/v1",
    token_url: Some("https://www.perplexity.ai/settings/api"),
    documentation_url: "https://docs.perplexity.ai/getting-started/quickstart",
    icon: "manage_search",
    color: "cyan-8",
    models_dev_id: Some("perplexity"),
    supports_transcription: false,
    aliases: &["https://api.perplexity.ai"],
    capabilities: &["chat"],
    configuration_fields: &[],
    management_key_url: None,
};

pub(crate) const MODULE: Module = Module::new("bridge.perplexity");

/// Apply only to a connection that explicitly selects the Perplexity adapter.
/// Endpoint inference alone picks a model policy, not a credential target.
pub(crate) fn configured_base_url(saved: &str) -> Cow<'_, str> {
    let saved = saved.trim_end_matches('/');
    if saved.ends_with("/v1") {
        Cow::Borrowed(saved)
    } else {
        Cow::Owned(format!("{saved}/v1"))
    }
}

pub(crate) fn configure(mut config: OpenAIConfig) -> OpenAIConfig {
    // The historical bridge forwards the requested tools and output schema;
    // the chosen endpoint then decides whether it supports them.
    config.dialect.quirks.supports_tools = true;
    config.dialect.quirks.supports_response_format = true;
    config.dialect.quirks.stream_include_usage = true;
    config.with_system_instructions_as_messages()
}

pub(crate) fn normalize_reasoning(responses: bool, controls: &mut Map<String, Value>) {
    let nested = controls.remove("reasoning");
    if !responses {
        // Chat supports no effort on this bridge, irrespective of model or value.
        controls.remove("reasoning_effort");
    } else if let Some(effort) =
        nested.and_then(|mut value| value.as_object_mut()?.remove("effort"))
    {
        controls.entry("reasoning_effort").or_insert(effort);
    }
    if controls.get("reasoning_effort") == Some(&Value::Null) {
        controls.remove("reasoning_effort");
    }
}

/// Apply Perplexity's owned generation controls before Rig serializes either protocol.
pub(crate) fn apply_control(
    request: &mut CompletionRequest,
    responses: bool,
    field: &str,
    value: &Value,
) -> bool {
    match (responses, field) {
        (false, "stop" | "presence_penalty" | "frequency_penalty" | "stream_options")
        | (true, "top_logprobs" | "store" | "metadata" | "user" | "truncation") => {
            set_control(request, field, value.clone());
            true
        }
        (true, "parallel_tool_calls") if !request.tools.is_empty() => {
            set_control(request, field, value.clone());
            true
        }
        (
            _,
            "seed"
            | "user"
            | "logit_bias"
            | "logprobs"
            | "top_logprobs"
            | "thinking"
            | "parallel_tool_calls"
            | "store"
            | "metadata"
            | "truncation"
            | "stop"
            | "presence_penalty"
            | "frequency_penalty"
            | "stream_options"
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
        ) => true,
        _ => false,
    }
}

pub(crate) fn adapt_request(responses: bool, request: &mut CompletionRequest) {
    let reasoning = request.options.reasoning.take();
    if !responses {
        return;
    }
    let effort = match reasoning {
        Some(Reasoning::Off) => Some("none"),
        Some(Reasoning::Effort(effort)) => Some(effort.as_str()),
        _ => None,
    };
    if let Some(effort) = effort {
        set_control(request, "reasoning", json!({"effort":effort}));
    }
    if let Some(top_p) = request.options.top_p.take() {
        set_control(request, "top_p", json!(top_p));
    }
    strip_provider_items(request);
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

fn strip_provider_items(request: &mut CompletionRequest) {
    // The bridge has no resumable reasoning IDs. Keep canonical assistant
    // text and tool call IDs, which still address a local replay or correction.
    request.chat_history.retain_mut(|message| {
        let Message::Assistant(assistant) = Arc::make_mut(message) else {
            return true;
        };
        assistant.origin = None;
        assistant.content = std::mem::take(&mut assistant.content)
            .into_iter()
            .filter(|item| {
                !matches!(
                    item,
                    AssistantContent::Reasoning(_) | AssistantContent::Opaque(_)
                )
            })
            .map(AssistantContent::into_canonical)
            .collect();
        !assistant.content.is_empty()
    });
}
