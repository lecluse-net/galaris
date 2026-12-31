use crate::app::inference::adapters::{Adapter, TextOptions};
use crate::app::inference::rig::RigProtocol;

pub(crate) static PROVIDER_MANAGEMENT: crate::app::llm::provider_catalog::Management =
    crate::app::llm::provider_catalog::Management {
        catalog: &super::catalog::Resources,
        ..crate::app::llm::provider_catalog::Management::DEFAULT
    };

pub(crate) static PROVIDER: Adapter = Adapter {
    protocol: Some(RigProtocol::Anthropic),
    text: |_| TextOptions {
        before_sampling: |_, never, request| {
            if never
                || request
                    .options
                    .reasoning
                    .is_some_and(|r| r != rig_core::completion::Reasoning::Off)
            {
                request.temperature = None;
                request.options.top_p = None;
            }
        },
        after_sampling: |request| {
            request.temperature = request.temperature.map(|t| t.clamp(0.0, 1.0));
            request.options.top_p = None;
        },
        ..TextOptions::default()
    },
    ..Adapter::DEFAULT
};
