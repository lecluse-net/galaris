use galaris_app_inference::adapters::{Adapter, TextOptions};
use galaris_app_inference::text::RigProtocol;
use rig_core::completion::{Effort, Reasoning};
use rig_core::providers::openai::wire;

pub static GEMINI: Adapter = Adapter {
    pcm_only: true,
    protocol: Some(RigProtocol::Compatible {
        dialect: &DIALECT,
        responses: false,
    }),
    specialties: &["image"],
    text: |responses| {
        if responses {
            TextOptions {
                keep_path: false,
                ..TextOptions::default()
            }
        } else {
            TextOptions {
                finish: |model, _, mut request| {
                    if model == Some("gemini-2.5-flash")
                        && let Some(effort) = effort(request.options.reasoning)
                    {
                        request.options.reasoning = None;
                        request = request
                            .additional_params(serde_json::json!({"reasoning_effort": effort}));
                    }
                    request
                },
                ..TextOptions::default()
            }
        }
    },
    ..Adapter::DEFAULT
};

pub const DIALECT: wire::Dialect = wire::Dialect::gateway("gemini", "", "GEMINI_API_KEY");

fn effort(reasoning: Option<Reasoning>) -> Option<&'static str> {
    match reasoning? {
        Reasoning::Off => Some("none"),
        Reasoning::Effort(Effort::Minimal | Effort::Low) => Some("low"),
        Reasoning::Effort(Effort::Medium) => Some("medium"),
        Reasoning::Effort(Effort::High | Effort::XHigh | Effort::Max) => Some("high"),
        _ => None,
    }
}

pub static TTS_MANAGEMENT: crate::app::llm::provider_catalog::Management =
    crate::app::llm::provider_catalog::Management {
        catalog: &super::catalog::Resources,
        ..crate::app::llm::provider_catalog::Management::DEFAULT
    };

pub static TTS: Adapter = Adapter {
    speech: Some(&super::llm_audio::Playback),

    ..Adapter::DEFAULT
};
