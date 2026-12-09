use serde_json::{Value, json};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Pixels {
    pub width: u32,
    pub height: u32,
}
impl Pixels {
    pub(crate) const fn new(width: u32, height: u32) -> Self {
        Self { width, height }
    }
    pub(crate) fn valid(self) -> bool {
        self.width > 0 && self.height > 0
    }
}

#[derive(Clone, Debug)]
pub(crate) struct Selection {
    pub pixels: Pixels,
    pub options: Value,
}

pub(crate) fn nearest<T>(
    requested: Pixels,
    candidates: impl IntoIterator<Item = (Pixels, T)>,
) -> Option<(Pixels, T)> {
    let (a, b) = (u128::from(requested.width), u128::from(requested.height));
    candidates
        .into_iter()
        .filter(|(p, _)| {
            p.valid()
                && p.width <= 8192
                && p.height <= 8192
                && u64::from(p.width) * u64::from(p.height) <= 33_554_432
        })
        .min_by_key(|(p, _)| {
            let (w, h) = (u128::from(p.width), u128::from(p.height));
            if w >= a && h >= b {
                (false, (w * b).max(h * a), w * h, 0, w, h)
            } else {
                let (dx, dy) = (w.abs_diff(a) * b, h.abs_diff(b) * a);
                (true, dx.max(dy), dx + dy, u128::MAX - w * h, w, h)
            }
        })
}

pub(crate) fn openai(model: &str, requested: Pixels) -> Option<Selection> {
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
        options: json!({"size":format!("{}x{}",pixels.width,pixels.height)}),
    })
}

const FLASH_25: &[(&str, u32, u32)] = &[
    ("1:1", 1024, 1024),
    ("2:3", 832, 1248),
    ("3:2", 1248, 832),
    ("3:4", 864, 1184),
    ("4:3", 1184, 864),
    ("4:5", 896, 1152),
    ("5:4", 1152, 896),
    ("9:16", 768, 1344),
    ("16:9", 1344, 768),
    ("21:9", 1536, 672),
];
const GEMINI_3: &[(&str, u32, u32)] = &[
    ("1:1", 1024, 1024),
    ("2:3", 848, 1264),
    ("3:2", 1264, 848),
    ("3:4", 896, 1200),
    ("4:3", 1200, 896),
    ("4:5", 928, 1152),
    ("5:4", 1152, 928),
    ("9:16", 768, 1376),
    ("16:9", 1376, 768),
    ("21:9", 1584, 672),
];
const FLASH_31_EXTRA: &[(&str, u32, u32)] = &[
    ("1:4", 512, 2048),
    ("4:1", 2048, 512),
    ("1:8", 384, 3072),
    ("8:1", 3072, 384),
];

pub(crate) fn gemini(model: &str, requested: Pixels) -> Option<Selection> {
    let name = model.strip_prefix("models/").unwrap_or(model);
    let flash = name.starts_with("gemini-3.1-flash");
    let (pixels, (ratio, tier)) = if name.starts_with("gemini-2.5-flash-image") {
        nearest(
            requested,
            FLASH_25
                .iter()
                .map(|&(ratio, w, h)| (Pixels::new(w, h), (ratio, None))),
        )?
    } else if name.contains("image")
        && (flash
            || name.starts_with("gemini-3-pro-image")
            || name.starts_with("gemini-3.1-pro-image"))
    {
        let base = GEMINI_3
            .iter()
            .chain(if flash { FLASH_31_EXTRA } else { &[] });
        let tiers: &[(u32, u32, &str)] = if flash && name.contains("lite") {
            &[(1, 1, "1K")]
        } else if flash {
            &[(1, 1, "1K"), (2, 1, "2K"), (4, 1, "4K"), (1, 2, "512")]
        } else {
            &[(1, 1, "1K"), (2, 1, "2K"), (4, 1, "4K")]
        };
        nearest(
            requested,
            base.flat_map(|&(ratio, w, h)| {
                tiers.iter().map(move |&(n, d, tier)| {
                    (Pixels::new(w * n / d, h * n / d), (ratio, Some(tier)))
                })
            }),
        )?
    } else {
        return None;
    };
    let mut options = json!({"aspectRatio":ratio});
    if let Some(tier) = tier {
        options["imageSize"] = json!(tier);
    }
    Some(Selection { pixels, options })
}

pub(crate) fn openrouter(model: &str, requested: Pixels) -> Option<Selection> {
    let (vendor, model) = model.split_once('/')?;
    let model = model.split(':').next()?;
    match vendor {
        "openai" => openai(model, requested),
        "google" => {
            let selected = gemini(model, requested)?;
            Some(Selection {
                pixels: selected.pixels,
                options: json!({
                    "aspect_ratio":selected.options["aspectRatio"],
                    "resolution":selected.options["imageSize"].as_str().unwrap_or("1K"),
                }),
            })
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn native_image_sizes_prefer_covering_then_use_the_closest_model_limit() {
        assert_eq!(
            openai("dall-e-3", Pixels::new(1200, 900)).unwrap().pixels,
            Pixels::new(1792, 1024)
        );
        assert_eq!(
            openai("dall-e-3", Pixels::new(2000, 1100)).unwrap().pixels,
            Pixels::new(1792, 1024)
        );
        let target = Pixels::new(500, 500);
        assert_eq!(
            gemini("gemini-3.1-flash-image-preview", target)
                .unwrap()
                .options["imageSize"],
            "512"
        );
        assert_eq!(
            gemini("gemini-3.1-flash-lite-image", target)
                .unwrap()
                .options["imageSize"],
            "1K"
        );
        assert_eq!(
            openrouter(
                "google/gemini-2.5-flash-image:variant",
                Pixels::new(1000, 1000)
            )
            .unwrap()
            .options,
            json!({"aspect_ratio":"1:1","resolution":"1K"})
        );
        assert!(openrouter("unknown/image", target).is_none());
    }
}
