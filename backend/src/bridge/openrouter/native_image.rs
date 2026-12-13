use serde_json::{Value, json};
use url::Url;

use crate::app::image::{
    dimensions::{self, Selection},
    native::{Body, Error, Input, options, path},
};

pub(crate) fn prepare(base: Url, input: Input) -> Result<(Body, Option<Selection>), Error> {
    let selected = input
        .preferred
        .and_then(|size| dimensions::openrouter(&input.model, size));
    let mut body = options(
        json!({"model":input.model,"prompt":input.prompt}),
        &selected,
    );
    if !input.sources.is_empty() {
        body["input_references"] = json!(
            input
                .sources
                .iter()
                .map(|source| json!({"type":"image_url","image_url":{"url":source.data_url()}}))
                .collect::<Vec<_>>()
        );
    }
    Ok((Body::Json(path(base, &["images"])?, body), selected))
}

pub(crate) fn resolution_rejected(raw: &[u8]) -> bool {
    let Ok(data) = serde_json::from_slice::<Value>(raw) else {
        return false;
    };
    data["error"]["metadata"]["failed_routing_step"] == "Filter by Image Capabilities"
        && data["error"]["message"]
            .as_str()
            .is_some_and(|message| message.contains("resolution: not supported."))
}
