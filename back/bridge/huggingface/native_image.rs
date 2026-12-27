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
    let (org, name) = super::hub_model(model).ok_or(Error::InvalidInput)?;
    let endpoint = path(
        Url::parse("https://router.huggingface.co").expect("pinned endpoint"),
        &["hf-inference", "models", org, name],
    )?;
    Ok((Body::Json(endpoint, json!({"inputs":input.prompt})), None))
}
