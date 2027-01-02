use galaris_app_inference::adapters::{Adapter, TextOptions};
use galaris_app_inference::text::RigProtocol;

pub static PROVIDER: Adapter = Adapter {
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
                control: |_, _, field, _| Ok(super::IGNORED_CHAT_FIELDS.contains(&field)),
                finish: |model, _, mut request| {
                    super::adapt_chat_request(model, &mut request);
                    request
                },
                ..TextOptions::default()
            }
        }
    },
    ..Adapter::DEFAULT
};
