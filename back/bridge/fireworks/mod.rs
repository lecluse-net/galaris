use std::sync::Arc;

use rig_core::{
    catalog::{ModelFacts, ModelSpec},
    completion::{CompletionRequest, Effort, Reasoning},
    message::{AssistantContent, Message},
    providers::{openai::wire::Dialect, registry::ProviderId},
};
use serde_json::{Map, Value, json};

use crate::app::llm::provider_catalog::ProviderProfile;
use crate::modules::Module;

pub(crate) mod native_image;

pub(crate) const PROVIDER_PROFILE: ProviderProfile = ProviderProfile {
    adapter: &crate::app::llm::provider_catalog::Management::DEFAULT,
    code: "fireworks",
    display_name: "Fireworks AI",
    provider_type: "openai_compatible",
    auth_type: "api_key",
    base_url: "https://api.fireworks.ai/inference/v1",
    token_url: Some("https://app.fireworks.ai/settings/users/api-keys"),
    documentation_url: "https://docs.fireworks.ai/api-reference/introduction",
    icon: "rocket_launch",
    color: "orange",
    models_dev_id: Some("fireworks-ai"),
    supports_transcription: false,
    aliases: &[],
    capabilities: &["chat", "vision", "image_generation", "embedding"],
    configuration_fields: &[],
    management_key_url: None,
};

pub(crate) const MODULE: Module = Module::new("bridge.fireworks");

pub(crate) const DIALECT: Dialect = Dialect::gateway("fireworks", "", "FIREWORKS_API_KEY");

pub(crate) fn normalize_reasoning(responses: bool, controls: &mut Map<String, Value>) {
    if let Some(reasoning) = controls.remove("reasoning")
        && let Some(effort) = reasoning.get("effort")
    {
        controls
            .entry("reasoning_effort")
            .and_modify(|flat| {
                if responses && flat.is_null() {
                    *flat = effort.clone();
                }
            })
            .or_insert_with(|| effort.clone());
    }
}

/// Different endpoints share metadata and user tracking, but not Chat's
/// prediction/sampling extensions or Responses' truncation.
pub(crate) fn apply_control(
    request: &mut CompletionRequest,
    responses: bool,
    field: &str,
    value: &Value,
) -> bool {
    match (responses, field) {
        (_, "parallel_tool_calls") if request.tools.is_empty() => true,
        (_, "parallel_tool_calls" | "metadata" | "user" | "top_logprobs")
        | (
            false,
            "presence_penalty" | "frequency_penalty" | "logit_bias" | "logprobs" | "stop"
            | "stream_options" | "prediction" | "seed",
        )
        | (true, "truncation") => {
            set_control(request, field, value.clone());
            true
        }
        (
            _,
            "store"
            | "verbosity"
            | "background"
            | "context_management"
            | "service_tier"
            | "thinking"
            | "cache_control"
            | "prompt_cache_key"
            | "prompt_cache_options"
            | "prompt_cache_retention"
            | "safety_identifier",
        )
        | (false, "truncation")
        | (
            true,
            "presence_penalty" | "frequency_penalty" | "logit_bias" | "logprobs" | "stop"
            | "stream_options" | "prediction" | "seed",
        ) => true,
        _ => false,
    }
}

pub(crate) fn adapt_request(request: &mut CompletionRequest, responses: bool) {
    // Unknown gateways in Rig forbid typed sampling options. Fireworks
    // accepts top_p in both routes; Chat seed is also an admitted wire field.
    if let Some(top_p) = request.options.top_p.take() {
        set_control(request, "top_p", json!(top_p));
    }
    let effort = match request.options.reasoning.take() {
        Some(Reasoning::Off) => Some("none"),
        Some(Reasoning::Effort(Effort::Minimal | Effort::Low)) => Some("low"),
        Some(Reasoning::Effort(Effort::Medium)) => Some("medium"),
        Some(Reasoning::Effort(Effort::High)) => Some("high"),
        Some(Reasoning::Effort(Effort::XHigh | Effort::Max)) => Some("max"),
        _ => None,
    };
    if responses {
        set_control(request, "store", json!(false));
        adapt_responses_history(request);
        if let Some(effort) = effort {
            set_control(request, "reasoning", json!({"effort": effort}));
        }
    } else if let Some(effort) = effort {
        set_control(request, "reasoning_effort", json!(effort));
    }
    request.temperature = request.temperature.map(|value| value.clamp(0.0, 2.0));
}

/// The legacy Responses profile does not depend on stored assistant item
/// identities. Keep plain text, visible reasoning, and the canonical tool
/// call identity; do not replay encrypted state or remote-only items.
fn adapt_responses_history(request: &mut CompletionRequest) {
    request.chat_history.retain_mut(|message| {
        let Message::Assistant(assistant) = &**message else {
            return true;
        };
        let needs_projection = assistant.content.iter().any(|block| match block {
            AssistantContent::Text(text) => text.native.is_some(),
            AssistantContent::ToolCall(call) => call.native.is_some(),
            _ => true,
        });
        if !needs_projection {
            return true;
        }
        let Message::Assistant(assistant) = Arc::make_mut(message) else {
            unreachable!("checked assistant turn");
        };
        assistant.content = std::mem::take(&mut assistant.content)
            .into_iter()
            .filter_map(|block| match block {
                AssistantContent::Reasoning(reasoning)
                    if !reasoning.redacted && !reasoning.text.trim().is_empty() =>
                {
                    Some(AssistantContent::text(format!(
                        "<think>\n{}\n</think>",
                        reasoning.text
                    )))
                }
                AssistantContent::Text(_) | AssistantContent::ToolCall(_) => {
                    Some(block.into_canonical())
                }
                _ => None,
            })
            .collect();
        !assistant.content.is_empty()
    });
}

/// Responses checks image capability under its OpenAI wire family and on
/// the final model component. Keep the actual qualified model in the request.
pub(crate) fn admitted_vision_facts(model: &str) -> ModelFacts {
    let id = model.rsplit('/').next().unwrap_or(model);
    let provider = ProviderId::catalog("openai").expect("Rig OpenAI wire registry");
    let mut spec = ModelSpec::new(provider, id);
    spec.input.image = true;
    ModelFacts::new(spec)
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
