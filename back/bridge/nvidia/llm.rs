use crate::app::inference::adapters::{Adapter, TextOptions};
use crate::app::inference::rig::RigProtocol;
use rig_core::providers::openai::wire;

pub(crate) static PROVIDER: Adapter = Adapter {
    protocol: Some(RigProtocol::Compatible {
        dialect: &DIALECT,
        responses: true,
    }),
    text: |responses| TextOptions {
        omit_store: true,
        configure: super::configure,
        strip_items: responses,
        prepare: |_, responses, request, controls| {
            super::normalize_reasoning(responses, controls, request);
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

pub(crate) const DIALECT: wire::Dialect = wire::Dialect::gateway("nvidia", "", "NVIDIA_API_KEY");
