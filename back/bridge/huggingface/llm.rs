use crate::app::inference::adapters::{Adapter, TextOptions};
use crate::app::inference::rig::RigProtocol;
use rig_core::completion::Reasoning;
use rig_core::providers::openai::wire;

pub(crate) static PROVIDER_MANAGEMENT: crate::app::llm::provider_catalog::Management =
    crate::app::llm::provider_catalog::Management {
        catalog: &super::catalog::Resources,
        ..crate::app::llm::provider_catalog::Management::DEFAULT
    };

pub(crate) static PROVIDER: Adapter = Adapter {
    embedding_match: |base| {
        url::Url::parse(base).is_ok_and(|url| {
            url.scheme() == "https"
                && url.host_str() == Some("router.huggingface.co")
                && url.path().trim_end_matches('/') == "/v1"
        })
    },
    embeddings: Some(super::llm_embeddings::configure),
    speech: Some(&super::llm_audio::Playback),
    transcription: Some(&super::llm_audio::Transcribe),

    protocol: Some(RigProtocol::Compatible {
        dialect: &wire::HUGGINGFACE,
        responses: true,
    }),
    specialties: &["transcription", "image"],
    text: |_| TextOptions {
        finish: |_, responses, mut request| {
            if responses && let Some(effort) = effort(request.options.reasoning) {
                request.options.reasoning = None;
                request =
                    request.additional_params(serde_json::json!({"reasoning":{"effort": effort}}));
            }
            request
        },
        ..TextOptions::default()
    },
    ..Adapter::DEFAULT
};

fn effort(reasoning: Option<Reasoning>) -> Option<&'static str> {
    match reasoning? {
        Reasoning::Off => Some("none"),
        Reasoning::Effort(effort) => Some(effort.as_str()),
        _ => None,
    }
}
