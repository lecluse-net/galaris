use crate::app::inference::adapters::{Adapter, TextOptions};
use crate::app::inference::rig::{RawReasoningPolicy, RigProtocol};
use rig_core::providers::openai::wire;

pub(crate) static PROVIDER_MANAGEMENT: crate::app::llm::provider_catalog::Management =
    crate::app::llm::provider_catalog::Management {
        quota: Some(|base, key, management| Box::pin(super::catalog::quota(base, key, management))),
        ..crate::app::llm::provider_catalog::Management::DEFAULT
    };

pub(crate) static PROVIDER: Adapter = Adapter {
    protocol: Some(RigProtocol::Compatible {
        dialect: &wire::DEEPSEEK,
        responses: true,
    }),
    text: |responses| TextOptions {
        keep_path: true,
        reasoning: |model| {
            if super::adjustable(model) {
                RawReasoningPolicy::Strict
            } else {
                RawReasoningPolicy::Omit
            }
        },
        prepare: |model, responses, request, controls| {
            super::adapt(model, responses, request, controls)?;
            Ok(false)
        },
        own_sampling: true,
        strip_items: responses,
        omit_store: true,
        ..TextOptions::default()
    },
    ..Adapter::DEFAULT
};
