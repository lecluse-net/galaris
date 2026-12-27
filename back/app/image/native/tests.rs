use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};

use axum::{
    Json, Router,
    extract::{Multipart, State},
    http::{HeaderMap, StatusCode},
    response::IntoResponse,
    routing::{get, post},
};

use super::*;

mod fireworks;

fn fixture() -> Vec<u8> {
    let mut buffer = Cursor::new(Vec::new());
    image::DynamicImage::new_rgba8(2, 1)
        .write_to(&mut buffer, ImageFormat::Png)
        .unwrap();
    buffer.into_inner()
}

fn input(model: &str, sources: Vec<Source>) -> Input {
    Input {
        model: model.into(),
        prompt: "Synthetic landscape".into(),
        preferred: Some(Pixels::new(1200, 900)),
        sources: sources
            .into_iter()
            .map(|source| Reference {
                media: source.media_type().into(),
                bytes: source.into_bytes(),
            })
            .collect(),
    }
}

async fn mock(routes: Router) -> (String, tokio::task::JoinHandle<()>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(listener, routes).await.unwrap() });
    (base, server)
}

#[test]
fn native_image_nano_banana_requests_4k_with_the_requested_framing() {
    for (model, tier) in [
        ("google/gemini-2.5-flash-image:variant", "1K"),
        ("Google/Nano_Banana_2_Lite:variant", "1K"),
        ("Studio - Nano Banana 3", "4K"),
    ] {
        let mut request = input(model, vec![]);
        request.preferred = Some(Pixels::new(4096, 4096));
        let attempt = Driver::OpenRouter
            .prepare("https://synthetic.invalid/v1", "fixture".into(), request)
            .unwrap();
        let Body::Json(_, body) = attempt.body else {
            panic!("expected OpenRouter JSON");
        };
        assert_eq!(body["model"], model);
        assert_eq!(body["resolution"], tier);
        assert_eq!(body["aspect_ratio"], "1:1");
    }
    for (model, landscape) in [
        ("gemini-nano-banana-3", Pixels::new(5440, 3060)),
        ("gemini-nano-banana-2.1", Pixels::new(5504, 3072)),
        ("Studio_NanoBanana-v3-preview", Pixels::new(5440, 3060)),
        ("NaNo-Banana-PRO", Pixels::new(5504, 3072)),
        ("Gemini-3.1-Flash-Image-preview", Pixels::new(5504, 3072)),
    ] {
        let routed = format!("google/{model}:variant");
        let mut request = input(&routed, vec![]);
        request.preferred = Some(Pixels::new(3840, 2160));
        let attempt = Driver::OpenRouter
            .prepare("https://synthetic.invalid/v1", "fixture".into(), request)
            .unwrap();
        let Body::Json(_, body) = attempt.body else {
            panic!("expected OpenRouter JSON");
        };
        assert_eq!(body["model"], routed);
        assert_eq!(body["resolution"], "4K", "{model}: {body}");
        assert_eq!(body["aspect_ratio"], "16:9");
        assert_eq!(attempt.selected.unwrap().pixels, landscape);

        let mut edit = input(
            &format!("models/{model}"),
            vec![Source::parse(fixture()).unwrap()],
        );
        edit.preferred = Some(Pixels::new(2160, 3840));
        let attempt = Driver::Gemini
            .prepare("https://synthetic.invalid/v1beta", "fixture".into(), edit)
            .unwrap();
        let Body::Json(url, body) = attempt.body else {
            panic!("expected Gemini JSON");
        };
        assert_eq!(
            url.path(),
            format!("/v1beta/models/{model}:generateContent")
        );
        assert_eq!(
            body["generationConfig"]["imageConfig"],
            json!({"imageSize":"4K","aspectRatio":"9:16"})
        );
        assert_eq!(
            attempt.selected.unwrap().pixels,
            Pixels::new(landscape.height, landscape.width)
        );
    }
}

#[test]
fn native_image_uses_pixel_sizes_for_explicit_size_models() {
    for (driver, model) in [
        (Driver::OpenAi, "gpt-image-2"),
        (Driver::OpenRouter, "openai/gpt-image-2:variant"),
    ] {
        let mut request = input(model, vec![]);
        request.preferred = Some(Pixels::new(3840, 2160));
        let attempt = driver
            .prepare("https://synthetic.invalid/v1", "fixture".into(), request)
            .unwrap();
        let Body::Json(_, body) = attempt.body else {
            panic!("expected image JSON");
        };
        assert_eq!(body["model"], model);
        assert_eq!(body["size"], "3840x2160");
        assert!(body.get("resolution").is_none());
        assert!(body.get("aspect_ratio").is_none());
    }
}

#[tokio::test]
async fn native_image_openai_edit_and_gemini_preserve_reference_bytes_and_real_dimensions() {
    let png = fixture();
    let encoded = STANDARD.encode(&png);
    let png_server = png.clone();
    let encoded_server = encoded.clone();
    let app=Router::new()
        .route("/openai/v1/images/edits",post(move|headers:HeaderMap,mut multipart:Multipart| {
            let png=png_server.clone();
            async move{
                assert_eq!(headers["authorization"],"Bearer synthetic-only");
                let mut fields=std::collections::BTreeMap::new();
                while let Some(field)=multipart.next_field().await.unwrap(){
                    let name=field.name().unwrap().to_owned();
                    let bytes=field.bytes().await.unwrap();
                    fields.insert(name,bytes);
                }
                assert_eq!(fields["image"].as_ref(),png.as_slice());
                assert_eq!(fields["size"].as_ref(),b"1536x1024");
                assert_eq!(fields["model"].as_ref(),b"gpt-image-1");
                ([("x-request-id","synthetic-openai")],Json(json!({
                    "data":[{"b64_json":STANDARD.encode(png)}],"usage":{"total_tokens":19}
                })))
            }
        }))
        .route("/gemini/v1beta/models/gemini-3.1-flash-image:generateContent",post(move|headers:HeaderMap,Json(body):Json<Value>| {
            let encoded=encoded_server.clone();
            async move{
                assert_eq!(headers["x-goog-api-key"],"synthetic-only");
                assert!(headers.get("authorization").is_none());
                assert_eq!(body["contents"][0]["parts"][1]["inlineData"]["data"],encoded);
                assert_eq!(body["generationConfig"]["responseModalities"],json!(["IMAGE"]));
                Json(json!({
                    "candidates":[{"content":{"parts":[
                        {"thought":true,"inlineData":{"data":"not a visible image"}},
                        {"inline_data":{"mime_type":"image/png","data":encoded}}
                    ]}}],
                    "usageMetadata":{"promptTokenCount":3,"candidatesTokenCount":7,"totalTokenCount":10}
                }))
            }
        }));
    let (base, server) = mock(app).await;
    for (provider, path, model, tokens) in [
        ("openai-api", "openai/v1", "gpt-image-1", 19),
        (
            "gemini",
            "gemini/v1beta/openai",
            "models/gemini-3.1-flash-image",
            10,
        ),
    ] {
        let transport = Driver::for_provider(provider)
            .unwrap()
            .prepare(
                &format!("{base}/{path}"),
                "synthetic-only".into(),
                input(model, vec![Source::parse(png.clone()).unwrap()]),
            )
            .unwrap();
        let Outcome::Generated(output) = transport.send().await.unwrap() else {
            panic!("expected an image");
        };
        assert_eq!(output.image.pixels, Pixels::new(2, 1));
        assert_eq!(output.image.media_type(), "image/png");
        assert_eq!(output.image.into_bytes(), png);
        assert_eq!(output.usage["total_tokens"], tokens);
        if provider == "openai-api" {
            assert_eq!(
                output.upstream_request_id.as_deref(),
                Some("synthetic-openai")
            );
        }
    }
    server.abort();
}

#[tokio::test]
async fn native_image_openrouter_keeps_defaults_without_trustworthy_sizes() {
    let lookups = Arc::new(AtomicUsize::new(0));
    let observed = lookups.clone();
    let png = STANDARD.encode(fixture());
    let app = Router::new()
        .route(
            "/v1/images/models/{author}/{model}/endpoints",
            get(move || {
                let call = observed.fetch_add(1, Ordering::SeqCst);
                async move {
                    if call == 0 {
                        return StatusCode::SERVICE_UNAVAILABLE.into_response();
                    }
                    Json(json!({"id":"example/different","endpoints":[{
                        "supported_parameters":{
                            "resolution":{"type":"enum","values":["4K"]}
                        }
                    }]}))
                    .into_response()
                }
            }),
        )
        .route(
            "/v1/images",
            post(move |Json(body): Json<Value>| {
                let png = png.clone();
                async move {
                    assert_eq!(
                        body,
                        json!({"model":"example/other","prompt":"Synthetic landscape"})
                    );
                    Json(json!({"data":[{"b64_json":png}]}))
                }
            }),
        );
    let (base, server) = mock(app).await;
    for (number, preferred) in [
        None,
        Some(Pixels::new(3840, 2160)),
        Some(Pixels::new(2160, 3840)),
    ]
    .into_iter()
    .enumerate()
    {
        let mut request = input("example/other", vec![]);
        request.preferred = preferred;
        let attempt = Driver::OpenRouter
            .prepare(&format!("{base}/v1"), "synthetic-only".into(), request)
            .unwrap();
        let Outcome::Generated(output) = attempt.send().await.unwrap() else {
            panic!("expected provider defaults");
        };
        assert_eq!(output.image.pixels, Pixels::new(2, 1));
        assert_eq!(lookups.load(Ordering::SeqCst), number);
    }
    server.abort();
}

#[tokio::test]
async fn native_image_openrouter_retries_only_after_a_specific_unbilled_rejection() {
    let count = Arc::new(AtomicUsize::new(0));
    let lookups = Arc::new(AtomicUsize::new(0));
    let observed = lookups.clone();
    let png = fixture();
    let source = Source::parse(png.clone()).unwrap();
    let input_ref = format!("data:image/png;base64,{}", STANDARD.encode(&png));
    let fixture_ref = input_ref.clone();
    let app = Router::new()
        .route(
            "/v1/images/models/example/landscape/endpoints",
            get(move || {
                observed.fetch_add(1, Ordering::SeqCst);
                async {
                    Json(json!({"id":"example/landscape","endpoints":[{
                        "supported_parameters":{
                            "input_references":{"min":1,"max":4},
                            "resolution":{"type":"enum","values":["1K","4K"]},
                            "aspect_ratio":{"type":"enum","values":["1:1","16:9"]}
                        }
                    }]}))
                }
            }),
        )
        .route(
            "/v1/images",
            post(
                move |State(count): State<Arc<AtomicUsize>>, Json(body): Json<Value>| {
                    let fixture_ref = fixture_ref.clone();
                    let fixture_b64 = STANDARD.encode(&png);
                    async move {
                        let call = count.fetch_add(1, Ordering::SeqCst);
                        assert_eq!(body["input_references"][0]["image_url"]["url"], fixture_ref);
                        assert_eq!(body["model"], "example/landscape:variant");
                        assert_eq!(body["aspect_ratio"], "16:9");
                        if call == 0 {
                            assert_eq!(body["resolution"], "4K");
                            (
                                StatusCode::BAD_REQUEST,
                                Json(json!({"error":{"message":"resolution: not supported.",
                    "metadata":{"failed_routing_step":"Filter by Image Capabilities"}}})),
                            )
                                .into_response()
                        } else {
                            assert!(body.get("resolution").is_none());
                            Json(json!({"data":[{"b64_json":fixture_b64}],"usage":{"cost":0.012}}))
                                .into_response()
                        }
                    }
                },
            ),
        )
        .with_state(count.clone());
    let (base, server) = mock(app).await;
    let mut request = input("example/landscape:variant", vec![source]);
    request.preferred = Some(Pixels::new(3840, 2160));
    let attempt = Driver::OpenRouter
        .prepare(&format!("{base}/v1"), "synthetic-only".into(), request)
        .unwrap();
    let Outcome::RetryWithoutResolution(fallback) = attempt.send().await.unwrap() else {
        panic!("expected a new billable-call permit");
    };
    assert_eq!(count.load(Ordering::SeqCst), 1);
    let Outcome::Generated(out) = fallback.send().await.unwrap() else {
        panic!("no second fallback");
    };
    assert_eq!(out.usage["cost"], 0.012);
    assert_eq!(count.load(Ordering::SeqCst), 2);
    assert_eq!(lookups.load(Ordering::SeqCst), 1);
    server.abort();
}

#[test]
fn mammouth_does_not_fetch_external_images() {
    let reply = json!({"choices":[{"message":{"images":[
        {"image_url":{"url":"https://untrusted.invalid/image.png"}},
        {"image_url":{"url":"data:image/png;base64,"}}
    ]}}]});
    assert!(matches!(
        bridge::mammouth::native_image::image_from_reply(&reply),
        Err(Error::InvalidOutput)
    ));
}

#[tokio::test]
async fn mammouth_creation_and_edit_preserve_inline_images_and_usage() {
    let png = fixture();
    let encoded = format!("data:image/png;base64,{}", STANDARD.encode(&png));
    let answers = Arc::new(AtomicUsize::new(0));
    let sent = answers.clone();
    let app = Router::new().route(
        "/custom/v1/chat/completions",
        post(move |headers: HeaderMap, Json(body): Json<Value>| {
            let sent = sent.clone();
            let encoded = encoded.clone();
            async move {
                let index = sent.fetch_add(1, Ordering::SeqCst);
                assert_eq!(headers["authorization"], "Bearer synthetic-key");
                assert_eq!(body["model"], "synthetic-image");
                assert_eq!(body["stream"], false);
                let content = body["messages"][0]["content"].as_array().unwrap();
                assert_eq!(content.len(), index + 1);
                assert!(content[0]["text"].as_str().unwrap().contains("1200x900"));
                if index == 1 {
                    assert_eq!(content[1]["image_url"]["url"], encoded);
                }
                (
                    [("x-request-id", "synthetic-image-id")],
                    Json(json!({
                        "choices":[{"message":{"images":[{"image_url":{"url":encoded}}]}}],
                        "usage":{"total_tokens":11}
                    })),
                )
            }
        }),
    );
    let (base, server) = mock(app).await;
    for (suffix, images) in [
        ("custom", vec![]),
        ("custom/v1/", vec![Source::parse(png.clone()).unwrap()]),
    ] {
        let attempt = Driver::for_provider("mammouth")
            .unwrap()
            .prepare(
                &format!("{base}/{suffix}"),
                "synthetic-key".into(),
                input("synthetic-image", images),
            )
            .unwrap();
        let Outcome::Generated(output) = attempt.send().await.unwrap() else {
            panic!("expected an inline image");
        };
        assert_eq!(output.image.pixels, Pixels::new(2, 1));
        assert_eq!(output.image.into_bytes(), png);
        assert_eq!(
            output.upstream_request_id.as_deref(),
            Some("synthetic-image-id")
        );
        assert_eq!(output.usage["total_tokens"], 11);
    }
    assert_eq!(answers.load(Ordering::SeqCst), 2);
    server.abort();
}

#[test]
fn native_image_huggingface_keeps_the_canonical_origin_and_rejects_bad_sources() {
    let attempt = Driver::HuggingFace
        .prepare(
            "https://proxy.example.invalid/v1",
            "synthetic-only".into(),
            input("fixture-org/fixture-model:hf-inference", vec![]),
        )
        .unwrap();
    let Body::Json(endpoint, body) = attempt.body else {
        panic!("expected JSON");
    };
    assert_eq!(
        endpoint.as_str(),
        "https://router.huggingface.co/hf-inference/models/fixture-org/fixture-model"
    );
    assert_eq!(body, json!({"inputs":"Synthetic landscape"}));
    assert!(matches!(
        Driver::HuggingFace.prepare(
            "https://proxy.example.invalid/v1",
            "synthetic-only".into(),
            input(
                "fixture-org/fixture-model",
                vec![Source::parse(fixture()).unwrap()]
            )
        ),
        Err(Error::Unsupported)
    ));
    assert!(matches!(
        Driver::HuggingFace.prepare(
            "https://proxy.example.invalid/v1",
            "synthetic-only".into(),
            input("../local", vec![])
        ),
        Err(Error::InvalidInput)
    ));
    let mut png = fixture();
    png.truncate(20);
    assert!(Source::parse(png).is_err());
}

#[test]
fn long_images_and_references_use_actual_format_and_configured_provider() {
    let mut image = Cursor::new(Vec::new());
    image::DynamicImage::new_rgba8(8_193, 1)
        .write_to(&mut image, ImageFormat::Bmp)
        .unwrap();
    let bytes = image.into_inner();
    let output = Source::parse(bytes.clone()).unwrap();
    assert_eq!(output.pixels, Pixels::new(8_193, 1));
    let image = Reference::new(bytes, "application/octet-stream", "opaque").unwrap();
    assert_eq!(image.media_type(), "image/bmp");
    let mut input = input("local-edit", vec![]);
    input.sources = (0..17)
        .map(|_| Reference::new(fixture(), "image/gif", "sample.gif").unwrap())
        .collect();
    input.prompt = "x".repeat(64_001);
    let prepared = Driver::OpenAi
        .prepare("http://127.0.0.1:1234/v1", String::new(), input)
        .unwrap();
    assert!(matches!(prepared.body, Body::Multipart(..)));
}
