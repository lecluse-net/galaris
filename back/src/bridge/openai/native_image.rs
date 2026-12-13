use reqwest::multipart::{Form, Part};
use serde_json::json;
use url::Url;

use crate::app::image::{
    dimensions::{self, Selection},
    native::{Body, Error, Input, options, path},
};

pub(crate) fn prepare(base: Url, input: Input) -> Result<(Body, Option<Selection>), Error> {
    if (input.model == "dall-e-2" && input.sources.len() > 1)
        || (input.model == "dall-e-3" && !input.sources.is_empty())
    {
        return Err(Error::Unsupported);
    }
    let selected = input
        .preferred
        .and_then(|size| dimensions::openai(&input.model, size));
    let gpt_image = input.model.starts_with("gpt-image-");
    if input.sources.is_empty() {
        let mut body = options(
            json!({"model":input.model,"prompt":input.prompt}),
            &selected,
        );
        if !gpt_image {
            body["response_format"] = json!("b64_json");
        }
        return Ok((
            Body::Json(path(base, &["images", "generations"])?, body),
            selected,
        ));
    }
    let mut form = Form::new()
        .text("model", input.model)
        .text("prompt", input.prompt);
    if !gpt_image {
        form = form.text("response_format", "b64_json");
    }
    if let Some(size) = selected
        .as_ref()
        .and_then(|size| size.options["size"].as_str())
    {
        form = form.text("size", size.to_owned());
    }
    let field = if input.sources.len() == 1 {
        "image"
    } else {
        "image[]"
    };
    for (index, source) in input.sources.into_iter().enumerate() {
        let media = source.media_type();
        let name = format!("source-{index}.{}", source.extension());
        let part = Part::bytes(source.into_bytes())
            .file_name(name)
            .mime_str(media)
            .map_err(|_| Error::InvalidInput)?;
        form = form.part(field, part);
    }
    Ok((
        Body::Multipart(path(base, &["images", "edits"])?, form),
        selected,
    ))
}
