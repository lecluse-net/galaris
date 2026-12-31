use crate::app::inference::adapters::{Adapter, TextOptions};
use crate::app::inference::rig::RigProtocol;
use rig_core::providers::openai::wire;

pub(crate) static PROVIDER_MANAGEMENT: crate::app::llm::provider_catalog::Management =
    crate::app::llm::provider_catalog::Management {
        catalog: &super::catalog::Resources,
        quota: Some(|base, key, management| Box::pin(super::catalog::quota(base, key, management))),
        ..crate::app::llm::provider_catalog::Management::DEFAULT
    };

pub(crate) static PROVIDER: Adapter = Adapter {
    protocol: Some(RigProtocol::Compatible {
        dialect: &DIALECT,
        responses: true,
    }),
    specialties: &["summary", "media", "image"],
    embedding_base: versioned,
    text: |_| TextOptions {
        base: Some(|url| versioned(url).into_owned()),
        finish: |_, responses, request| {
            if responses {
                request.additional_params(serde_json::json!({"store":false}))
            } else {
                request
            }
        },
        ..TextOptions::default()
    },
    ..Adapter::DEFAULT
};

pub(crate) const DIALECT: wire::Dialect =
    wire::Dialect::gateway("mammouth", "", "MAMMOUTH_API_KEY");

fn versioned(base: &str) -> std::borrow::Cow<'_, str> {
    let base = base.trim_end_matches('/');
    if base.ends_with("/v1") {
        base.into()
    } else {
        format!("{base}/v1").into()
    }
}
