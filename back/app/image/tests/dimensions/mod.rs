use super::*;

#[test]
fn native_image_sizes_prefer_covering_then_use_the_closest_model_limit() {
    for (requested, expected) in [
        (Pixels::new(1200, 900), Pixels::new(1792, 1024)),
        (Pixels::new(2000, 1100), Pixels::new(1792, 1024)),
    ] {
        let selected = resolve(Some("openai"), "dall-e-3", requested).unwrap();
        assert_eq!(selected.pixels, expected);
    }
    let target = Pixels::new(500, 500);
    assert!(resolve(Some("unknown"), "image", target).is_none());
    assert!(resolve(Some("another"), "nano-banana-3", target).is_none());
    assert!(resolve(None, "gpt-image-2-nano-banana-3", target).is_none());
}
