use crate::app::inference::adapters::{Adapter, TextOptions};
use crate::app::inference::rig::RigProtocol;

pub(crate) static PROVIDER: Adapter = Adapter {
    protocol: Some(RigProtocol::Compatible {
        dialect: &super::DIALECT,
        responses: true,
    }),
    specialties: &["image"],
    text: |_| TextOptions {
        keep_path: true,
        parallel_tools: true,
        admitted_vision: Some(|wire| {
            let facts = super::admitted_vision_facts(&wire.model);
            wire.with_facts(facts)
        }),
        prepare: |_, responses, _, controls| {
            super::normalize_reasoning(responses, controls);
            Ok(false)
        },
        control: |request, responses, field, value| {
            Ok(super::apply_control(request, responses, field, value)
                || (field == "reasoning_effort" && value.is_null()))
        },
        own_sampling: true,
        finish: |_, responses, mut request| {
            super::adapt_request(&mut request, responses);
            request
        },
        ..TextOptions::default()
    },
    ..Adapter::DEFAULT
};
