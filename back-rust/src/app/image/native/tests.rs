use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};

use axum::{
    Json, Router,
    extract::{Multipart, State},
    http::{HeaderMap, StatusCode},
    response::IntoResponse,
    routing::post,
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
        sources,
    }
}

async fn mock(routes: Router) -> (String, tokio::task::JoinHandle<()>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(listener, routes).await.unwrap() });
    (base, server)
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
async fn native_image_openrouter_retries_only_after_a_specific_unbilled_rejection() {
    let count = Arc::new(AtomicUsize::new(0));
    let png = fixture();
    let source = Source::parse(png.clone()).unwrap();
    let input_ref = source.data_url();
    let fixture_ref = input_ref.clone();
    let app = Router::new()
        .route(
            "/v1/images",
            post(
                move |State(count): State<Arc<AtomicUsize>>, Json(body): Json<Value>| {
                    let fixture_ref = fixture_ref.clone();
                    let fixture_b64 = STANDARD.encode(&png);
                    async move {
                        let call = count.fetch_add(1, Ordering::SeqCst);
                        assert_eq!(body["input_references"][0]["image_url"]["url"], fixture_ref);
                        assert!(body.get("aspect_ratio").is_some());
                        if call == 0 {
                            assert!(body.get("resolution").is_some());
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
    let attempt = Driver::OpenRouter
        .prepare(
            &format!("{base}/v1"),
            "synthetic-only".into(),
            input("google/gemini-3.1-flash-image", vec![source]),
        )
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
