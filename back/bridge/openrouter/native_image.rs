use serde_json::{Value, json};
use url::Url;

use galaris_app_image::{
    geometry::{Pixels, Selection},
    request::{Body, Error, Input, path},
};

mod capabilities;
pub use capabilities::apply_advertised_size;

fn model_parts(model: &str) -> Option<(&str, &str)> {
    let (author, slug) = model.split_once('/')?;
    Some((author, slug.split(':').next()?))
}

pub fn prepare(
    base: Url,
    input: Input,
    resolve: fn(Option<&str>, &str, Pixels) -> Option<Selection>,
) -> Result<(Body, Option<Selection>), Error> {
    let selected = input.preferred.and_then(|size| {
        let (author, name) = model_parts(&input.model)
            .map_or((None, input.model.as_str()), |(author, name)| {
                (Some(author), name)
            });
        resolve(author, name, size)
    });
    let mut body = json!({"model":input.model,"prompt":input.prompt});
    if let Some(size) = selected {
        if let Some(frame) = size.framing {
            body["aspect_ratio"] = json!(frame.ratio);
            body["resolution"] = json!(frame.tier.unwrap_or("1K"));
        } else {
            body["size"] = json!(size.pixels.to_string());
        }
    }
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

pub fn resolution_rejected(raw: &[u8]) -> bool {
    let Ok(data) = serde_json::from_slice::<Value>(raw) else {
        return false;
    };
    data["error"]["metadata"]["failed_routing_step"] == "Filter by Image Capabilities"
        && data["error"]["message"]
            .as_str()
            .is_some_and(|message| message.contains("resolution: not supported."))
}
