use super::*;

const MODEL: &str = "accounts/fireworks/models/stable-diffusion-xl-1024-v1-0";

#[tokio::test]
async fn fireworks_diffusion_sends_selected_pixels_and_returns_image_bytes_once() {
    let png = fixture();
    let provider_png = png.clone();
    let submissions = Arc::new(AtomicUsize::new(0));
    let app = Router::new()
        .route(
            "/inference/v1/image_generation/accounts/fireworks/models/stable-diffusion-xl-1024-v1-0",
            post(
                move |State(submissions): State<Arc<AtomicUsize>>,
                      headers: HeaderMap,
                      Json(body): Json<Value>| {
                    let png = provider_png.clone();
                    async move {
                        assert_eq!(submissions.fetch_add(1, Ordering::SeqCst), 0);
                        assert_eq!(headers["accept"], "image/png");
                        assert_eq!(headers["authorization"], "Bearer synthetic-only");
                        assert_eq!(
                            body,
                            json!({"prompt":"Synthetic landscape","width":1152,"height":896,"samples":1})
                        );
                        (
                            [
                                ("content-type", "image/png; fixture=yes"),
                                ("x-request-id", "synthetic-fireworks-image"),
                            ],
                            png,
                        )
                    }
                },
            ),
        )
        .with_state(submissions.clone());
    let (base, server) = mock(app).await;
    let endpoint = format!("{base}/inference/v1/");
    let driver = Driver::for_provider("fireworks").expect("registered Fireworks diffusion");
    for rejected in [
        input(MODEL, vec![Source::parse(png.clone()).unwrap()]),
        input("accounts/fireworks/models/flux-kontext-pro", vec![]),
        input("accounts/fireworks/models/../synthetic", vec![]),
    ] {
        assert!(matches!(
            driver.prepare(&endpoint, "synthetic-only".into(), rejected),
            Err(Error::Unsupported)
        ));
    }
    assert_eq!(submissions.load(Ordering::SeqCst), 0);
    let attempt = driver
        .prepare(&endpoint, "synthetic-only".into(), input(MODEL, vec![]))
        .unwrap();
    assert_eq!(
        attempt.selected.as_ref().map(|size| size.pixels),
        Some(Pixels::new(1152, 896))
    );
    let Outcome::Generated(output) = attempt.send().await.unwrap() else {
        panic!("no implicit Fireworks fallback");
    };
    assert_eq!(output.image.pixels, Pixels::new(2, 1));
    assert_eq!(output.image.media_type(), "image/png");
    assert_eq!(output.image.into_bytes(), png);
    assert_eq!(output.usage, json!({}));
    assert_eq!(
        output.upstream_request_id.as_deref(),
        Some("synthetic-fireworks-image")
    );
    assert_eq!(submissions.load(Ordering::SeqCst), 1);
    server.abort();
}

#[tokio::test]
async fn fireworks_diffusion_checks_content_despite_wrong_header_without_replay() {
    use axum::extract::Path;

    let submissions = Arc::new(AtomicUsize::new(0));
    let app = Router::new()
        .route(
            "/{output}/inference/v1/image_generation/{*model}",
            post(
                |Path((output, _)): Path<(String, String)>,
                 State(submissions): State<Arc<AtomicUsize>>| async move {
                    submissions.fetch_add(1, Ordering::SeqCst);
                    match output.as_str() {
                        "json" => ([("content-type", "application/json")], fixture()),
                        "bad" => ([("content-type", "image/png")], b"not an image".to_vec()),
                        _ => panic!("unsupported fixture"),
                    }
                },
            ),
        )
        .with_state(submissions.clone());
    let (base, server) = mock(app).await;
    let driver = Driver::for_provider("fireworks").expect("registered Fireworks diffusion");
    for output in ["json", "bad"] {
        let attempt = driver
            .prepare(
                &format!("{base}/{output}/inference/v1"),
                "synthetic-only".into(),
                input(MODEL, vec![]),
            )
            .unwrap();
        let outcome = attempt.send().await;
        if output == "json" {
            assert!(matches!(outcome, Ok(Outcome::Generated(_))));
        } else {
            assert!(matches!(outcome, Err(Error::InvalidOutput)));
        }
    }
    assert_eq!(submissions.load(Ordering::SeqCst), 2);
    server.abort();
}
