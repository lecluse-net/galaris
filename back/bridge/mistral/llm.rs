use galaris_app_inference::adapters::{Adapter, TextOptions};
use galaris_app_inference::text::RigProtocol;
use rig_core::providers::openai::wire;

pub static PROVIDER: Adapter = Adapter {
    protocol: Some(RigProtocol::Compatible {
        dialect: &wire::MISTRAL,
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
                image_input: true,
                control: |request, _, field, value| {
                    Ok(super::apply_chat_control(request, field, value))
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
