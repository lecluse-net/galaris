use crate::app::inference::adapters::{Adapter, TextOptions};
use crate::app::inference::rig::RigProtocol;
use rig_core::completion::CompletionResponse;
use rig_core::providers::openai::wire;

pub(crate) static PROVIDER_MANAGEMENT: crate::app::llm::provider_catalog::Management =
    crate::app::llm::provider_catalog::Management {
        catalog: &super::catalog::Resources,
        quota: Some(|base, key, management| Box::pin(super::catalog::quota(base, key, management))),
        metadata_key: true,
        management_key: true,
        ..crate::app::llm::provider_catalog::Management::DEFAULT
    };

pub(crate) static PROVIDER: Adapter = Adapter {
    transcription: Some(&super::llm_audio::Transcribe),

    decision: Some(crate::bridge::systemone::Protocol::OpenRouter),
    protocol: Some(RigProtocol::Compatible {
        dialect: &wire::OPENROUTER,
        responses: true,
    }),
    specialties: &["summary", "media", "transcription", "music", "image"],
    reported_cost: openrouter_cost,
    text: |_| TextOptions {
        finish: |_, responses, request| {
            if responses {
                request.additional_params(serde_json::json!({"store":false}))
            } else {
                request
            }
        },
        ..TextOptions::default()
    },
    ..Adapter::DEFAULT
};

fn openrouter_cost(response: &CompletionResponse) -> Option<f64> {
    if response.provider() != wire::OPENROUTER.name {
        return None;
    }
    ["/usage/cost", "/usage/cost_details/upstream_inference_cost"]
        .into_iter()
        .filter_map(|path| response.raw.pointer(path))
        .find_map(|value| {
            value
                .as_f64()
                .or_else(|| value.as_str()?.parse().ok())
                .filter(|cost| cost.is_finite() && *cost >= 0.0)
        })
}
