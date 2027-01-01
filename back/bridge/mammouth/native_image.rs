//! Mammouth uses Chat Completions for both generation and editing.
use serde_json::{Value, json};
use url::Url;

use crate::app::image::{
    dimensions::Selection,
    native::{Body, Error, Input, path},
};

pub(crate) fn prepare(base: Url, input: Input) -> Result<(Body, Option<Selection>), Error> {
    let segments = if base.path().trim_end_matches('/').ends_with("/v1") {
        &["chat", "completions"][..]
    } else {
        &["v1", "chat", "completions"][..]
    };
    let mut prompt = format!("Generate an image. {}", input.prompt);
    if let Some(size) = input.preferred {
        prompt.push_str(&format!("\nPreferred dimensions: {size} pixels."));
    }
    let mut content = vec![json!({"type":"text","text":prompt})];
    content.extend(
        input
            .sources
            .iter()
            .map(|reference| json!({"type":"image_url","image_url":{"url":reference.data_url()}})),
    );
    let body = json!({
        "model":input.model,
        "stream":false,
        "messages":[{"role":"user","content":content}]
    });
    Ok((Body::Json(path(base, segments)?, body), None))
}

pub(crate) fn image_from_reply(reply: &Value) -> Result<(&str, Value), Error> {
    // Never visit a third-party URL supplied in a model response.
    // The common publication path validates decoded bytes and dimensions.
    let encoded = reply["choices"]
        .as_array()
        .into_iter()
        .flatten()
        .flat_map(|choice| choice["message"]["images"].as_array().into_iter().flatten())
        .filter_map(|image| image["image_url"]["url"].as_str())
        .find_map(|data| {
            let (header, bytes) = data.split_once(',')?;
            (header.starts_with("data:image/") && header.ends_with(";base64") && !bytes.is_empty())
                .then_some(bytes)
        })
        .ok_or(Error::InvalidOutput)?;
    let usage = reply["usage"]
        .as_object()
        .map_or_else(|| json!({}), |_| reply["usage"].clone());
    Ok((encoded, usage))
}

#[cfg(test)]
#[path = "tests/native_image.rs"]
mod tests;
