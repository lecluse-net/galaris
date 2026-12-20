//! Resolve Google image families without rewriting the configured model identifier.
use std::sync::LazyLock;

use regex::Regex;
use unicode_normalization::UnicodeNormalization;

use crate::app::image::dimensions::{Framing, Pixels, Selection, nearest};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Family {
    Legacy,
    Pro,
    Flash,
    FlashLite,
    Banana21,
    Banana3,
}

// Match complete family names within a provider slug or alias. Separators,
// packaging labels and release suffixes vary. A version is a complete number,
// so a future "30" cannot accidentally opt into the "3" price or sizes.
fn family(model: &str) -> Option<Family> {
    static GEMINI: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
            r"(?x)
            (?:^|[.\s]) gemini [.\s]* (2[.\s]5|3(?:[.\s]1)?) [.\s]*
            (flash|pro) [.\s]* (?:(lite)[.\s]*)? image (?:[.\s]|$)
        ",
        )
        .unwrap()
    });
    static BANANA: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
            r"(?x)
            (?:^|[.\s]) nano [.\s]* banana
            (?: [.\s]* (?:v(?:ersion)?[.\s]*)? (2\s1|[0-9]+(?:\.[0-9]+)?|pro) )?
            (?: [.\s]* (lite) )? (?:[.\s]|$)
        ",
        )
        .unwrap()
    });
    let name: String = model
        .nfkc()
        .map(|c| match c {
            'a'..='z' | 'A'..='Z' | '0'..='9' | '.' => c.to_ascii_lowercase(),
            _ => ' ',
        })
        .collect();
    let lite = name.split_whitespace().any(|token| token == "lite");
    if let Some(found) = GEMINI.captures(&name) {
        return match (&found[1], &found[2]) {
            ("2.5" | "2 5", "flash") => Some(Family::Legacy),
            ("3.1" | "3 1", "flash") if lite || found.get(3).is_some() => Some(Family::FlashLite),
            ("3.1" | "3 1", "flash") => Some(Family::Flash),
            ("3" | "3.1" | "3 1", "pro") => Some(Family::Pro),
            _ => None,
        };
    }
    let alias = BANANA.captures(&name)?;
    match alias.get(1).map(|part| part.as_str()) {
        Some("2" | "2.0") | None if lite || alias.get(2).is_some() => Some(Family::FlashLite),
        Some("3" | "3.0") => Some(Family::Banana3),
        Some("2.1" | "2 1") => Some(Family::Banana21),
        Some("2" | "2.0") => Some(Family::Flash),
        Some("pro") => Some(Family::Pro),
        Some("1" | "1.0") | None => Some(Family::Legacy),
        _ => None,
    }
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
const GEMINI_3_EXTENDED: &[(&str, u32, u32)] = &[
    ("1:4", 512, 2048),
    ("4:1", 2048, 512),
    ("1:8", 384, 3072),
    ("8:1", 3072, 384),
];

// Google's Nano Banana 3 table rounds each ratio independently. Its 2K and
// 4K dimensions cannot be inferred by scaling the 1K image. All 8K sizes
// exceed the pixel budget enforced by nearest and the decoder.
// https://ai.google.dev/gemini-api/docs/generate-content/image-generation
const NANO_BANANA_3: &[(&str, [(u32, u32); 3])] = &[
    ("1:1", [(1024, 1024), (2048, 2048), (4096, 4096)]),
    ("1:4", [(512, 2048), (1024, 4096), (2048, 8192)]),
    ("1:8", [(352, 2816), (704, 5632), (1408, 11264)]),
    ("2:3", [(832, 1248), (1664, 2496), (3328, 4992)]),
    ("3:2", [(1248, 832), (2496, 1664), (4992, 3328)]),
    ("3:4", [(864, 1152), (1752, 2336), (3504, 4672)]),
    ("4:1", [(2048, 512), (4096, 1024), (8192, 2048)]),
    ("4:3", [(1152, 864), (2336, 1752), (4672, 3504)]),
    ("4:5", [(895, 1120), (1817, 2272), (3634, 4544)]),
    ("5:4", [(1120, 895), (2272, 1817), (4544, 3634)]),
    ("8:1", [(2816, 352), (5632, 704), (11264, 1408)]),
    ("9:16", [(756, 1344), (1530, 2720), (3060, 5440)]),
    ("16:9", [(1344, 756), (2720, 1530), (5440, 3060)]),
    ("21:9", [(1493, 640), (3061, 1312), (6122, 2624)]),
];

pub(super) fn select(model: &str, requested: Pixels) -> Option<Selection> {
    let family = family(model)?;
    let (pixels, (ratio, tier)) = if family == Family::Legacy {
        nearest(
            requested,
            FLASH_25
                .iter()
                .map(|&(ratio, w, h)| (Pixels::new(w, h), (ratio, None))),
        )?
    } else if family == Family::Banana3 {
        nearest(
            requested,
            NANO_BANANA_3.iter().flat_map(|&(ratio, sizes)| {
                ["1K", "2K", "4K"]
                    .into_iter()
                    .zip(sizes)
                    .map(move |(tier, (w, h))| (Pixels::new(w, h), (ratio, Some(tier))))
            }),
        )?
    } else {
        let extended = family != Family::Pro;
        let base = GEMINI_3
            .iter()
            .chain(if extended { GEMINI_3_EXTENDED } else { &[] });
        let tiers: &[(u32, u32, &str)] = if family == Family::FlashLite {
            &[(1, 1, "1K")]
        } else if family == Family::Flash {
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
    };
    Some(Selection {
        pixels,
        framing: Some(Framing { ratio, tier }),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_image_recognizes_google_aliases_without_upgrading_limited_models() {
        let uhd = Pixels::new(3840, 2160);
        for (name, expected) in [
            ("models/gemini-2.5-flash-image-preview", None),
            ("Nano Banana", None),
            ("Nano Banana 2 Lite", Some("1K")),
            ("NanoBanana2Lite", Some("1K")),
            ("Gemini3.1FlashLiteImage", Some("1K")),
            ("gemini-3.1-flash-lite-image", Some("1K")),
            ("Google: Nano Banana Pro (Gemini 3 Pro Image)", Some("4K")),
            ("my_NANO-banana_pro_preview", Some("4K")),
            ("NanoBanana2", Some("4K")),
            ("studio.nano.banana.3.preview", Some("4K")),
            ("Studio / Nano Banana 2.1 - fast", Some("4K")),
            ("Google - Nano–Banana_V3_2026", Some("4K")),
            ("custom/Gemini-3.1-Flash-Image-preview", Some("4K")),
        ] {
            let frame = select(name, uhd).unwrap().framing.unwrap();
            assert_eq!(frame.tier, expected, "{name}");
        }
        for name in [
            "google/gemini-3.1-flash",
            "banana-3",
            "nano-images",
            "nanobananagrapher-3",
            "gemini-nano-banana-30",
            "nano-banana-2.10",
            "another-nano-text-banana",
        ] {
            assert!(select(name, uhd).is_none(), "{name}");
        }
    }

    #[test]
    fn native_image_google_sizes_keep_their_native_rounding_and_smallest_tier() {
        let target = Pixels::new(500, 500);
        for (model, tier) in [
            ("gemini-3.1-flash-image-preview", "512"),
            ("gemini-3.1-flash-lite-image", "1K"),
            ("gemini-nano-banana-2.1", "1K"),
            ("nano_banana_2_1", "1K"),
        ] {
            assert_eq!(
                select(model, target).unwrap().framing.unwrap().tier,
                Some(tier),
                "{model}"
            );
        }
        for (size, ratio, tier) in [
            (Pixels::new(1344, 756), "16:9", "1K"),
            (Pixels::new(2720, 1530), "16:9", "2K"),
            (Pixels::new(4096, 4096), "1:1", "4K"),
            (Pixels::new(4672, 3504), "4:3", "4K"),
        ] {
            let selected = select("gemini-nano-banana-3", size).unwrap();
            assert_eq!(selected.pixels, size);
            let framing = selected.framing.unwrap();
            assert_eq!((framing.ratio, framing.tier), (ratio, Some(tier)));
        }
    }
}
