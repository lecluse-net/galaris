use reqwest::multipart::{Form, Part};
use serde_json::json;
use url::Url;

use crate::app::image::{
    dimensions::{Pixels, Selection, SizeResolver, nearest},
    native::{Body, Error, Input, path},
};

pub(crate) const SIZE_RESOLVER: SizeResolver = SizeResolver {
    author: "openai",
    select: select_size,
};

fn select_size(model: &str, requested: Pixels) -> Option<Selection> {
    let fixed: &[(u32, u32)] = if model.starts_with("gpt-image-1") {
        &[(1024, 1024), (1536, 1024), (1024, 1536)]
    } else if model == "dall-e-2" {
        &[(256, 256), (512, 512), (1024, 1024)]
    } else if model == "dall-e-3" {
        &[(1024, 1024), (1792, 1024), (1024, 1792)]
    } else {
        &[]
    };
    let (pixels, ()) = if model.starts_with("gpt-image-2") {
        nearest(
            requested,
            (16..=3840)
                .step_by(16)
                .flat_map(|w| (16..=3840).step_by(16).map(move |h| (w, h)))
                .filter(|&(w, h)| {
                    w.max(h) <= 3 * w.min(h) && (655_360..=8_294_400).contains(&(w * h))
                })
                .map(|(w, h)| (Pixels::new(w, h), ())),
        )?
    } else {
        nearest(
            requested,
            fixed.iter().map(|&(w, h)| (Pixels::new(w, h), ())),
        )?
    };
    Some(Selection {
        pixels,
        framing: None,
    })
}

pub(crate) fn prepare(base: Url, input: Input) -> Result<(Body, Option<Selection>), Error> {
    if (input.model == "dall-e-2" && input.sources.len() > 1)
        || (input.model == "dall-e-3" && !input.sources.is_empty())
    {
        return Err(Error::Unsupported);
    }
    let selected = input
        .preferred
        .and_then(|size| select_size(&input.model, size));
    let gpt_image = input.model.starts_with("gpt-image-");
    if input.sources.is_empty() {
        let mut body = json!({"model":input.model,"prompt":input.prompt});
        if let Some(size) = selected {
            body["size"] = json!(size.pixels.to_string());
        }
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
    if let Some(size) = selected {
        form = form.text("size", size.pixels.to_string());
    }
    let field = if input.sources.len() == 1 {
        "image"
    } else {
        "image[]"
    };
    for (index, source) in input.sources.into_iter().enumerate() {
        let media = source.media_type().to_owned();
        let name = format!("source-{index}.{}", source.extension());
        let part = Part::bytes(source.into_bytes())
            .file_name(name)
            .mime_str(&media)
            .map_err(|_| Error::InvalidInput)?;
        form = form.part(field, part);
    }
    Ok((
        Body::Multipart(path(base, &["images", "edits"])?, form),
        selected,
    ))
}
