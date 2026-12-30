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
