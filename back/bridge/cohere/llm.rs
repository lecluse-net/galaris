use crate::app::inference::adapters::{Adapter, TextOptions};
use crate::app::inference::rig::{RawReasoningPolicy, RigProtocol};

pub(crate) static PROVIDER: Adapter = Adapter {
    protocol: Some(RigProtocol::Compatible {
        dialect: &super::CHAT_DIALECT,
        responses: false,
    }),
    text: |responses| {
        if responses {
            TextOptions {
                keep_path: false,
                ..TextOptions::default()
            }
        } else {
            TextOptions {
                reasoning: |model| {
                    if super::supports_reasoning(model) {
                        RawReasoningPolicy::Strict
                    } else {
                        RawReasoningPolicy::Omit
                    }
                },
                control: |request, _, field, value| {
                    Ok(super::apply_chat_control(request, field, value)
                        || (field == "reasoning_effort" && value.is_null()))
                },
                own_sampling: false,
                finish: |_, _, mut request| {
                    super::adapt_chat_request(&mut request);
                    request
                },
                ..TextOptions::default()
            }
        }
    },
    ..Adapter::DEFAULT
};
