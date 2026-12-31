use crate::app::inference::adapters::{Adapter, TextOptions};
use crate::app::inference::rig::{RawReasoningPolicy, RigProtocol};
use rig_core::providers::openai::wire;

pub(crate) static PROVIDER: Adapter = Adapter {
    protocol: Some(RigProtocol::Compatible {
        dialect: &wire::GROQ,
        responses: true,
    }),
    specialties: &["transcription"],
    text: |responses| TextOptions {
        image_input: responses,
        reasoning: |model| {
            if !super::accepts_reasoning_effort(model) {
                RawReasoningPolicy::Omit
            } else if super::accepts_default_alias(model) {
                RawReasoningPolicy::DefaultAlias
            } else {
                RawReasoningPolicy::Strict
            }
        },
        control: |request, responses, field, value| {
            if super::omits_control(responses, field)
                || (field == "reasoning_effort" && value.is_null())
            {
                return Ok(true);
            }
            if !responses && field == "user" {
                let user = value.as_str().ok_or("The user must be a string")?;
                request
                    .additional_params
                    .get_or_insert_with(|| serde_json::json!({}))["user"] = serde_json::json!(user);
                return Ok(true);
            }
            Ok(false)
        },
        own_sampling: true,
        finish: |model, responses, mut request| {
            super::adapt_request(model, responses, &mut request);
            request
        },
        ..TextOptions::default()
    },
    ..Adapter::DEFAULT
};
