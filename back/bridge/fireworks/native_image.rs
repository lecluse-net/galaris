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
            options: json!({}),
        }),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fireworks_diffusion_uses_only_the_five_native_models_and_size_buckets() {
        let base = Url::parse("https://synthetic.invalid/custom/V1/").unwrap();
        for &model in SDXL_MODELS {
            for (requested, expected) in [
                ((1200, 900), (1152, 896)),
                ((900, 1200), (896, 1152)),
                ((640, 480), (1152, 896)),
                ((100_000, 100_000), (1024, 1024)),
                ((640, 1536), (640, 1536)),
            ] {
                let (Body::Json(endpoint, wire), Some(selected)) = prepare(
                    base.clone(),
                    Input {
                        model: format!("accounts/fireworks/models/{model}"),
                        prompt: "Synthetic pixels".into(),
                        preferred: Some(Pixels::new(requested.0, requested.1)),
                        sources: vec![],
                    },
                )
                .unwrap() else {
                    panic!("expected native Fireworks size");
                };
                assert_eq!(
                    endpoint.path(),
                    format!("/custom/V1/image_generation/accounts/fireworks/models/{model}")
                );
                assert_eq!(selected.pixels, Pixels::new(expected.0, expected.1));
                assert_eq!(wire["width"], expected.0);
                assert_eq!(wire["height"], expected.1);
            }
        }
    }
}
