use galaris_app_inference::adapters::{Adapter, TextOptions};
use galaris_app_inference::text::RigProtocol;

pub static API_MANAGEMENT: crate::app::llm::provider_catalog::Management =
    crate::app::llm::provider_catalog::Management {
        catalog: &super::catalog::Resources,
        ..crate::app::llm::provider_catalog::Management::DEFAULT
    };

pub static API: Adapter = Adapter {
    protocol: Some(RigProtocol::OpenAiResponses),
    text: |responses| TextOptions {
        published_limit: true,
        before_sampling: |model, _, request| {
            // Rig 0.45 lacks sampling rules for these reasoning models.
            if model == Some("gpt-5.5-pro")
                || (model == Some("gpt-5.5")
                    && request.options.reasoning != Some(rig_core::completion::Reasoning::Off))
            {
                request.temperature = None;
            }
        },
        finish: if responses {
            |_, _, request| request.additional_params(serde_json::json!({"store":false}))
        } else {
            |_, _, request| request
        },
        ..TextOptions::default()
    },
    specialties: &["summary", "media", "transcription", "image"],
    ..Adapter::DEFAULT
};

pub static CHATGPT: Adapter = Adapter {
    text: |priority| TextOptions {
        fixed_generation: true,
        deep_controls: |controls| {
            if controls
                .get("reasoning_effort")
                .and_then(serde_json::Value::as_str)
                != Some("none")
            {
                controls
                    .entry("reasoning_summary".to_owned())
                    .or_insert_with(|| serde_json::Value::from("auto"));
            }
        },
        finish: if priority {
            |_, _, request| {
                request.additional_params(serde_json::json!({"service_tier":"priority"}))
            }
        } else {
            |_, _, request| request
        },
        ..TextOptions::default()
    },
    ..Adapter::DEFAULT
};
