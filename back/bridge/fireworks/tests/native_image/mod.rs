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
