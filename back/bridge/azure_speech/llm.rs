use galaris_app_inference::adapters::Adapter;

pub static PROVIDER_MANAGEMENT: crate::app::llm::provider_catalog::Management =
    crate::app::llm::provider_catalog::Management {
        catalog: &super::catalog::Resources,
        ..crate::app::llm::provider_catalog::Management::DEFAULT
    };

pub static PROVIDER: Adapter = Adapter {
    speech: Some(&super::llm_audio::Playback),

    ..Adapter::DEFAULT
};
