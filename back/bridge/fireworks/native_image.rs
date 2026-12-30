//! Fireworks synchronous diffusion transport with provider-owned SDXL buckets.

use serde_json::json;
use url::Url;

use crate::app::image::{
    dimensions::{Pixels, Selection, nearest},
    native::{Body, Error, Input, path},
};

const SDXL_MODELS: &[&str] = &[
    "playground-v2-5-1024px-aesthetic",
    "japanese-stable-diffusion-xl",
    "playground-v2-1024px-aesthetic",
    "stable-diffusion-xl-1024-v1-0",
    "SSD-1B",
];

const NATIVE_SIZES: &[(u32, u32)] = &[
    (1024, 1024),
    (1152, 896),
    (896, 1152),
    (1216, 832),
    (832, 1216),
    (1344, 768),
    (768, 1344),
    (1536, 640),
    (640, 1536),
];

pub(crate) fn prepare(base: Url, input: Input) -> Result<(Body, Option<Selection>), Error> {
    let name = input
        .model
        .strip_prefix("accounts/fireworks/models/")
        .filter(|model| SDXL_MODELS.contains(model))
        .ok_or(Error::Unsupported)?;
    if !input.sources.is_empty() {
        return Err(Error::Unsupported);
    }

    let requested = input.preferred.unwrap_or(Pixels::new(1024, 1024));
    let (pixels, ()) = nearest(
        requested,
        NATIVE_SIZES.iter().map(|&(w, h)| (Pixels::new(w, h), ())),
    )
    .ok_or(Error::Unsupported)?;
    let endpoint = path(
        base,
        &["image_generation", "accounts", "fireworks", "models", name],
    )?;
    let body = json!({
        "prompt": input.prompt,
        "width": pixels.width,
        "height": pixels.height,
        "samples": 1,
    });
    Ok((
        Body::Json(endpoint, body),
        Some(Selection {
            pixels,
            framing: None,
        }),
    ))
}

#[cfg(test)]
#[path = "tests/native_image/mod.rs"]
mod tests;
