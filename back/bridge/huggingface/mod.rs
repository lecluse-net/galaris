use crate::app::llm::provider_catalog::ProviderProfile;

pub const PROVIDER_PROFILE: ProviderProfile = ProviderProfile {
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
mod catalog;
pub mod embeddings;
mod execution;
pub mod llm;
mod llm_audio;
pub mod model;
pub mod native_image;

use audio::audio_route;
pub use embeddings::{EmbeddingError, EmbeddingProtocol, HuggingFaceEmbeddings};
pub use model::hub_model;
