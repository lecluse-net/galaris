use galaris_app_inference::adapters::Adapter;

pub static PROVIDER_MANAGEMENT: crate::app::llm::provider_catalog::Management =
    crate::app::llm::provider_catalog::Management {
        catalog: &super::catalog::Resources,
        quota: Some(|base, key, management| Box::pin(super::catalog::quota(base, key, management))),
        ..crate::app::llm::provider_catalog::Management::DEFAULT
    };

pub static PROVIDER: Adapter = Adapter {
    speech: Some(&super::llm_audio::Playback),
    transcription: Some(&super::llm_audio::Transcribe),
    custom_audio: true,

    specialties: &["transcription", "music", "sound"],
    ..Adapter::DEFAULT
};
