pub(crate) use super::text::{API, API_MANAGEMENT, CHATGPT};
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
