use crate::app::inference::adapters::{Adapter, TextOptions};
use crate::app::inference::rig::{RawReasoningPolicy, RigProtocol};
use rig_core::providers::openai::wire;

pub(crate) static PROVIDER_MANAGEMENT: crate::app::llm::provider_catalog::Management =
    crate::app::llm::provider_catalog::Management {
        catalog_base: super::configured_base_url,
        ..crate::app::llm::provider_catalog::Management::DEFAULT
    };

pub(crate) static PROVIDER: Adapter = Adapter {
    protocol: Some(RigProtocol::Compatible {
        dialect: &wire::PERPLEXITY,
        responses: true,
    }),
    embedding_base: super::configured_base_url,
    text: |responses| TextOptions {
        base: Some(|url| super::configured_base_url(url).into_owned()),
        chat_fallback: responses,
        reasoning: if responses {
            |_| RawReasoningPolicy::Strict
        } else {
            |_| RawReasoningPolicy::Omit
        },
        configure: super::configure,
        strip_items: responses,
        prepare: |_, responses, _, controls| {
            super::normalize_reasoning(responses, controls);
            Ok(false)
        },
        control: |request, responses, field, value| {
            Ok(super::apply_control(request, responses, field, value))
        },
        own_sampling: true,
        finish: |_, responses, mut request| {
            super::adapt_request(responses, &mut request);
            request
        },
        ..TextOptions::default()
    },
    ..Adapter::DEFAULT
};
