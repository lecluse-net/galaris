use serde_json::json;
use url::Url;

use crate::app::image::{
    dimensions::Selection,
    native::{Body, Error, Input, path},
};

pub(crate) fn prepare(input: Input) -> Result<(Body, Option<Selection>), Error> {
    if !input.sources.is_empty() {
        return Err(Error::Unsupported);
    }
    let (model, provider) = input
        .model
        .split_once(':')
        .map_or((input.model.as_str(), None), |(name, service)| {
            (name, Some(service))
        });
    if provider.is_some_and(|provider| provider != "hf-inference") {
        return Err(Error::Unsupported);
    }
    let (org, name) = model.split_once('/').ok_or(Error::InvalidInput)?;
    let segment = |part: &str| {
        !matches!(part, "" | "." | "..")
            && part
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'.' | b'_' | b'-'))
    };
    if !segment(org) || !segment(name) {
        return Err(Error::InvalidInput);
    }
    let endpoint = path(
        Url::parse("https://router.huggingface.co").expect("pinned endpoint"),
        &["hf-inference", "models", org, name],
    )?;
    Ok((Body::Json(endpoint, json!({"inputs":input.prompt})), None))
}
