use std::sync::Arc;

use rig_core::completion::{CompletionRequest, Effort, Reasoning};
use rig_core::message::{AssistantContent, Message};
use serde_json::{Value, json};

use crate::app::llm::provider_catalog::ProviderProfile;
use crate::modules::Module;

pub(crate) const PROVIDER_PROFILE: ProviderProfile = ProviderProfile {
    adapter: &crate::app::llm::provider_catalog::Management::DEFAULT,
    code: "groq",
    display_name: "Groq",
    provider_type: "openai_compatible",
    auth_type: "api_key",
    base_url: "https://api.groq.com/openai/v1",
    token_url: Some("https://console.groq.com/keys"),
    documentation_url: "https://console.groq.com/docs/quickstart",
    icon: "bolt",
    color: "red",
    models_dev_id: Some("groq"),
    supports_transcription: true,
    aliases: &[],
    capabilities: &["chat", "vision", "transcription"],
    configuration_fields: &[],
    management_key_url: None,
};

pub(crate) const MODULE: Module = Module::new("bridge.groq");

#[derive(Clone, Copy)]
enum ReasoningProfile {
    Graded,
    Toggle,
    Enabled,
    Unsupported,
}

fn reasoning_profile(model: Option<&str>) -> ReasoningProfile {
    let model = model.unwrap_or_default();
    if model.starts_with("openai/gpt-oss") {
        ReasoningProfile::Graded
    } else if model.starts_with("qwen/qwen3") {
        ReasoningProfile::Toggle
    } else if ["qwen-qwq", "deepseek-r1", "llama-4-maverick"]
        .iter()
        .any(|prefix| model.starts_with(prefix))
    {
        ReasoningProfile::Enabled
    } else {
        ReasoningProfile::Unsupported
    }
}

pub(crate) fn accepts_default_alias(model: Option<&str>) -> bool {
    matches!(
        reasoning_profile(model),
        ReasoningProfile::Toggle | ReasoningProfile::Enabled
    )
}

pub(crate) fn accepts_reasoning_effort(model: Option<&str>) -> bool {
    !matches!(reasoning_profile(model), ReasoningProfile::Unsupported)
}

pub(crate) fn omits_control(responses: bool, field: &str) -> bool {
    matches!(
        field,
        "logprobs" | "top_logprobs" | "logit_bias" | "presence_penalty" | "frequency_penalty"
    ) || responses && matches!(field, "user" | "seed" | "stop" | "stream_options")
}

/// Translate logical effort to the model's Groq setting before Rig encodes the request.
pub(crate) fn adapt_request(model: Option<&str>, responses: bool, request: &mut CompletionRequest) {
    let effort =
        request
            .options
            .reasoning
            .take()
            .and_then(|reasoning| match reasoning_profile(model) {
                ReasoningProfile::Unsupported => None,
                ReasoningProfile::Enabled => Some("default"),
                ReasoningProfile::Toggle => Some(if reasoning == Reasoning::Off {
                    "none"
                } else {
                    "default"
                }),
                ReasoningProfile::Graded => match reasoning {
                    Reasoning::Off | Reasoning::Effort(Effort::Minimal | Effort::Low) => {
                        Some("low")
                    }
                    Reasoning::Effort(Effort::Medium) => Some("medium"),
                    Reasoning::Effort(Effort::High | Effort::XHigh | Effort::Max) => Some("high"),
                    _ => None,
                },
            });
    request.temperature = request.temperature.map(|value| value.clamp(0.0, 2.0));

    // Rig has no typed Groq Responses option mapping. The two endpoints also
    // use different wire representations for the same logical reasoning effort.
    let top_p = if responses {
        request.options.seed = None;
        omit_response_items(request);
        request.options.top_p.take()
    } else {
        None
    };
    if effort.is_none() && top_p.is_none() {
        return;
    }
    if let Some(fields) = request
        .additional_params
        .get_or_insert_with(|| Value::Object(Default::default()))
        .as_object_mut()
    {
        if let Some(effort) = effort {
            if responses {
                fields.insert("reasoning".into(), json!({"effort": effort}));
            } else {
                fields.insert("reasoning_effort".into(), json!(effort));
            }
        }
        if let Some(top_p) = top_p {
            fields.insert("top_p".into(), json!(top_p));
        }
    }
}

fn omit_response_items(request: &mut CompletionRequest) {
    // The Python Groq Responses policy never reuses server-side item IDs.
    // Keep assistant text and portable tool calls, including the call ID
    // that connects the correction feedback to the tool call.
    request.chat_history.retain_mut(|message| {
        let Message::Assistant(assistant) = Arc::make_mut(message) else {
            return true;
        };
        assistant.origin = None;
        assistant.content = std::mem::take(&mut assistant.content)
            .into_iter()
            .filter(|block| {
                !matches!(
                    block,
                    AssistantContent::Reasoning(_) | AssistantContent::Opaque(_)
                )
            })
            .map(AssistantContent::into_canonical)
            .collect();
        !assistant.content.is_empty()
    });
}

pub(crate) mod llm;
