use crate::app::inference::adapters::{Adapter, TextOptions};
use crate::app::inference::rig::RigProtocol;
use rig_core::providers::openai::wire;

pub(crate) static PROVIDER: Adapter = Adapter {
    protocol: Some(RigProtocol::Compatible {
        dialect: &wire::TOGETHER,
        responses: false,
    }),
    text: |responses| {
        if responses {
            TextOptions {
                keep_path: true,
                ..TextOptions::default()
            }
        } else {
            TextOptions {
                keep_path: true,
                prepare: |_, _, _, controls| {
                    super::normalize_reasoning(controls);
                    Ok(false)
                },
                control: |request, _, field, value| {
                    Ok(super::apply_chat_control(request, field, value)
                        || (field == "reasoning_effort" && value.is_null()))
                },
                own_sampling: true,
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
