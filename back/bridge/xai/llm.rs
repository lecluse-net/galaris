use crate::app::inference::adapters::{Adapter, TextOptions};
use crate::app::inference::rig::{RawReasoningPolicy, RigProtocol};

pub(crate) static PROVIDER: Adapter = Adapter {
    protocol: Some(RigProtocol::Compatible {
        dialect: &rig_core::providers::xai::DIALECT,
        responses: true,
    }),
    text: |_| TextOptions {
        compact: super::prepare_compact,
        keep_path: true,
        configure: |mut config| {
            config.dialect.quirks.responses.system_instructions =
                rig_core::providers::openai::responses_api::SystemInstructionsPlacement::Instructions;
            config
        },
        reasoning: |model| {
            if super::supports_reasoning(model) {
                RawReasoningPolicy::Strict
            } else {
                RawReasoningPolicy::Omit
            }
        },
        prepare: |model, responses, request, controls| {
            super::adapt(model, responses, request, controls)?;
            Ok(true)
        },
        ..TextOptions::default()
    },
    ..Adapter::DEFAULT
};
