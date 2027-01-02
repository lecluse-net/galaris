use crate::app::llm::provider_catalog::ProviderProfile;
use crate::modules::Module;

pub(crate) const PROVIDER_PROFILE: ProviderProfile = ProviderProfile {
    adapter: &llm::PROVIDER_MANAGEMENT,
    code: "huggingface",
    display_name: "Hugging Face",
    provider_type: "openai_compatible",
    auth_type: "api_key",
    base_url: "https://router.huggingface.co/v1",
    token_url: Some("https://huggingface.co/settings/tokens"),
    documentation_url: "https://huggingface.co/docs/inference-providers/index",
    icon: "sentiment_satisfied",
    color: "amber",
    models_dev_id: Some("huggingface"),
    supports_transcription: true,
    aliases: &[],
    capabilities: &[
        "chat",
        "vision",
        "embedding",
        "transcription",
        "speech",
        "image_generation",
    ],
    configuration_fields: &[],
    management_key_url: None,
};

mod audio;
mod embeddings;

pub(crate) use audio::audio_route;

pub(crate) use embeddings::{EmbeddingError, EmbeddingProtocol, HuggingFaceEmbeddings};

/// Hub routes bind exactly one namespace and one repository. Encode each
/// separately. Prevent URL normalization from dropping or joining segments.
pub(crate) fn hub_model(name: &str) -> Option<(&str, &str)> {
    let (owner, model) = name.split_once('/')?;
    [owner, model]
        .into_iter()
        .all(|part| {
            !matches!(part, "" | "." | "..") && !part.contains(['/', ':', '\t', '\r', '\n', '\0'])
        })
        .then_some((owner, model))
}

pub(crate) const MODULE: Module = Module::new("bridge.huggingface");

pub(crate) mod native_image;

pub(crate) mod llm;

pub(crate) mod catalog;

pub(crate) mod llm_audio;

pub(crate) mod llm_embeddings;

#[cfg(test)]
mod tests;
