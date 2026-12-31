use crate::app::inference::adapters::{Adapter, TextOptions};
use crate::app::inference::rig::RigProtocol;

pub(crate) static API_MANAGEMENT: crate::app::llm::provider_catalog::Management =
    crate::app::llm::provider_catalog::Management {
        catalog: &super::catalog::Resources,
        ..crate::app::llm::provider_catalog::Management::DEFAULT
    };

pub(crate) static API: Adapter = Adapter {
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

pub(crate) static CHATGPT_MANAGEMENT: crate::app::llm::provider_catalog::Management =
    crate::app::llm::provider_catalog::Management {
        account: Some(crate::app::llm::provider_specialized::Account {
            models: |state, id, owner| Box::pin(super::codex::catalog::models(state, id, owner)),
            quota: |state, id, owner| Box::pin(super::codex::catalog::quota(state, id, owner)),
            missing: "Configure the ChatGPT subscription first",
        }),
        alias: |public, model, catalog_id| {
            public["id"] = serde_json::json!(model);
            public["name"] = serde_json::json!(format!(
                "{} Fast",
                public["name"].as_str().unwrap_or(catalog_id)
            ));
        },
        lookup: |model| {
            model
                .strip_suffix(":fast")
                .filter(|base| !base.is_empty())
                .unwrap_or(model)
        },
        ..crate::app::llm::provider_catalog::Management::DEFAULT
    };

pub(crate) static CHATGPT: Adapter = Adapter {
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

pub(crate) fn subscription_wire(
    base_url: &str,
    model: String,
    access_token: String,
    account_id: Option<String>,
) -> Result<
    (
        rig_core::providers::openai::responses_api::wire::Responses,
        bool,
    ),
    crate::app::inference::contracts::InferenceError,
> {
    use crate::app::inference::contracts::InferenceError;
    use rig_core::providers::{
        chatgpt,
        openai::{OpenAIConfig, responses_api::wire::Responses, wire},
    };
    let base_model = model.strip_suffix(":fast").filter(|base| !base.is_empty());
    let priority = base_model.is_some();
    let model = base_model.unwrap_or(&model);
    if model.trim().is_empty() {
        return Err(InferenceError::Unavailable("The model name is missing"));
    }
    let mut config = OpenAIConfig::with_key(&chatgpt::DIALECT, access_token)
        .with_base_url(base_url.trim_end_matches('/'));
    config.account_id = account_id;
    config.identity = Some(wire::CallerIdentity {
        originator: "codex_cli_rs".into(),
        user_agent: "codex_cli_rs/0.0.0 (Galaris)".into(),
    });

    Ok((Responses::new(config, model).with_strict_tools(), priority))
}

pub(crate) fn specialist(code: &str) -> Option<(&'static str, &'static [&'static str])> {
    let kind = super::API_PROFILE.provider_type;
    match code {
        "openai" => Some((kind, &["transcription", "media", "image"])),
        code if code == kind => Some((kind, API.specialties)),
        _ => None,
    }
}
