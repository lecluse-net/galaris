use std::sync::{Arc, Mutex};

use axum::{
    Json, Router,
    body::Body,
    extract::{Path, State},
    http::{HeaderMap, StatusCode, Uri},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use rig_core::http_client::Bytes;

use super::*;
use crate::bridge::huggingface::{EmbeddingError, HuggingFaceEmbeddings};

#[tokio::test]
async fn embedding_connection_failure_preserves_only_safe_diagnostics() {
    let socket = tokio::net::TcpSocket::new_v4().unwrap();
    socket.bind("127.0.0.1:0".parse().unwrap()).unwrap();
    // Reserve the port without listening so the connection is refused.
    let base = format!("http://{}/private-route", socket.local_addr().unwrap());
    let driver = EmbeddingDriver::new(&base, "fixture".into(), "private-key".into(), None).unwrap();
    let batch = EmbeddingBatch::new(vec!["private-input".into()], None).unwrap();
    let mut diagnostic = Value::Null;
    let Err(error) = driver.run_traced(batch, &mut diagnostic).await else {
        panic!("Expected a connection failure");
    };
    assert_eq!(diagnostic["reason"], "connection");
    assert_eq!(diagnostic["http_status"], Value::Null);
    assert!(!diagnostic.to_string().contains("private"));
    assert!(!error.to_string().contains("private"));
}

#[derive(Default)]
struct Probe {
    asks: Mutex<Vec<String>>,
    posts: Mutex<Vec<(String, Value)>>,
}

fn verify_header(headers: &HeaderMap) {
    assert_eq!(headers["authorization"], "Bearer fixture-hf-inference");
    assert_eq!(headers["accept-encoding"], "identity");
}

async fn discover(
    State(probe): State<Arc<Probe>>,
    Path(model): Path<String>,
    headers: HeaderMap,
    uri: Uri,
) -> Response {
    verify_header(&headers);
    assert_eq!(
        uri.query(),
        Some("expand=inferenceProviderMapping&expand=tags")
    );
    probe.asks.lock().unwrap().push(model.clone());
    let response = match model.as_str() {
        "live" => json!({
            "inferenceProviderMapping":[
                {"provider":"deepinfra","status":"live","task":"feature-extraction","providerId":"https://outside.invalid/mapped"},
                {"provider":"unknown-provider","status":"live","task":"feature-extraction","providerId":"untrusted"},
                {"provider":"hf-inference","status":"live","task":"sentence-similarity","providerId":"ignored/native"},
            ],
            "tags":["feature-extraction"],
        }),
        "staging" => json!({
            "inferenceProviderMapping":{
                "hf-inference":{"status":"staging","task":"feature-extraction","providerId":"ignored"},
                "deepinfra":{"status":"live","task":"feature-extraction","providerId":"https://outside.invalid/mapped"},
            },
        }),
        "no-tags" => json!({
            "inferenceProviderMapping":{
                "hf-inference":{"status":"live","task":"sentence-similarity","providerId":"ignored"},
                "deepinfra":{"status":"live","task":"sentence-similarity","providerId":"ignored"},
            },
        }),
        "redirect" => {
            return (
                StatusCode::TEMPORARY_REDIRECT,
                [("location", "/api/models/fixture/live")],
            )
                .into_response();
        }
        "big-catalog" => {
            return oversized(
                5,
                r#"{"inferenceProviderMapping":{"deepinfra":{"status":"live","task":"feature-extraction","providerId":"vendor/mapped"}}}"#,
            );
        }
        _ => panic!("Unexpected synthetic model {model}"),
    };
    Json(response).into_response()
}

async fn infer(
    State(probe): State<Arc<Probe>>,
    headers: HeaderMap,
    uri: Uri,
    Json(body): Json<Value>,
) -> Response {
    verify_header(&headers);
    probe
        .posts
        .lock()
        .unwrap()
        .push((uri.path().into(), body.clone()));
    let native = uri.path().starts_with("/hf-inference/");
    let first = &body[if native { "inputs" } else { "input" }][0];
    if first == "bad" {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    }
    if first == "redirect-post" {
        return (
            StatusCode::TEMPORARY_REDIRECT,
            [("location", "/deepinfra/v1/openai/embeddings")],
        )
            .into_response();
    }
    if first == "overflow" {
        return oversized(33, "[[1.0,0.0],[0.0,1.0]]");
    }
    if native {
        return (
            [("x-request-id", "hf-native-id")],
            Json(json!([[1.0, 0.0], [0.0, 1.0]])),
        )
            .into_response();
    }
    Json(json!({"model":"vendor/effective", "id":"hf-deepinfra-id",
        "data":[{"index":1,"embedding":[0.0,1.0]},{"index":0,"embedding":[1.0,0.0]}],
        "usage":{"prompt_tokens":8,"total_tokens":8,"cost":0.036},
    }))
    .into_response()
}

fn oversized(chunks: usize, suffix: &'static str) -> Response {
    let chunk = Bytes::from(vec![b' '; 1_000_000]);
    let chunks = futures_util::stream::iter(
        (0..chunks)
            .map(move |_| Ok::<_, std::io::Error>(chunk.clone()))
            .chain(std::iter::once(Ok(Bytes::from_static(suffix.as_bytes())))),
    );
    Body::from_stream(chunks).into_response()
}

async fn launch() -> (Arc<Probe>, Url, tokio::task::JoinHandle<()>) {
    let probe = Arc::new(Probe::default());
    let router = Router::new()
        .route("/api/models/fixture/{model}", get(discover))
        .route(
            "/hf-inference/models/fixture/live/pipeline/feature-extraction",
            post(infer),
        )
        .route("/deepinfra/v1/openai/embeddings", post(infer))
        .with_state(probe.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let origin = Url::parse(&format!("http://{}/", listener.local_addr().unwrap())).unwrap();
    let task = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    (probe, origin, task)
}

async fn embed(
    origin: &Url,
    model: &str,
    first: &str,
    dimensions: Option<usize>,
) -> Result<EmbeddingOutput, InferenceError> {
    let configured = HuggingFaceEmbeddings::fixture(
        model.into(),
        "fixture-hf-inference",
        crate::app::inference::transport::provider_transport().unwrap(),
        origin,
    );
    let driver = EmbeddingDriver::routed(configured, dimensions);
    driver
        .run(EmbeddingBatch::new(vec![first.into(), "second".into()], dimensions).unwrap())
        .await
}

#[tokio::test]
async fn mistral_embedding_keeps_the_compatible_request_and_sorted_vectors() {
    async fn embed_fixture(headers: HeaderMap, Json(body): Json<Value>) -> Json<Value> {
        assert_eq!(headers["authorization"], "Bearer fixture-mistral-embedding");
        assert_eq!(body, json!({"model":"mistral-embed","input":["first","second"]}));
        Json(json!({
            "id":"embedding-mistral-fixture", "model":"mistral-embed",
            "data":[{"index":1,"embedding":[0.0,1.0]},{"index":0,"embedding":[1.0,0.0]}],
            "usage":{"prompt_tokens":8,"total_tokens":8},
        }))
    }

    let router = Router::new().route("/v1/embeddings", post(embed_fixture));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base_url = format!("http://{}/v1/", listener.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    let driver = EmbeddingDriver::new(
        &base_url,
        "mistral-embed".into(),
        "fixture-mistral-embedding".into(),
        None,
    )
    .unwrap();
    let output = driver
        .run(EmbeddingBatch::new(vec![" first ".into(), "second".into()], None).unwrap())
        .await
        .unwrap();
    assert_eq!(output.vectors, vec![vec![1.0, 0.0], vec![0.0, 1.0]]);
    assert_eq!(output.receipt.model, "mistral-embed");
    assert_eq!(output.receipt.total_tokens, Some(8));
    assert_eq!(output.usage.input_tokens, 8);
    server.abort();
}

#[tokio::test]
async fn huggingface_embedding_routes_keep_native_priority_and_deepinfra_receipts() {
    let (probe, origin, task) = launch().await;
    let native = embed(&origin, "fixture/live", " first ", None)
        .await
        .unwrap();
    assert_eq!(native.vectors, vec![vec![1.0, 0.0], vec![0.0, 1.0]]);
    assert_eq!(native.receipt.model, "fixture/live");
    assert_eq!(
        native.receipt.upstream_request_id.as_deref(),
        Some("hf-native-id")
    );
    assert_eq!(native.usage.token_quality, UsageQuality::Unknown);
    assert!(native.raw_usage.is_none());
    for model in ["fixture/live:deepinfra", "fixture/staging"] {
        let output = embed(&origin, model, " first ", Some(2)).await.unwrap();
        assert_eq!(output.vectors, native.vectors);
        assert_eq!(output.receipt.model, "vendor/effective");
        assert_eq!(
            output.receipt.upstream_request_id.as_deref(),
            Some("hf-deepinfra-id")
        );
        assert_eq!(output.usage.cost, 0.036);
        assert_eq!(output.usage.input_tokens, 8);
        assert_eq!(output.usage.cost_quality, UsageQuality::Exact);
        assert_eq!(output.receipt.total_tokens, Some(8));
    }
    let posts = probe.posts.lock().unwrap();
    assert_eq!(posts.len(), 3);
    assert_eq!(
        posts[0],
        (
            "/hf-inference/models/fixture/live/pipeline/feature-extraction".into(),
            json!({"inputs":["first","second"]})
        )
    );
    assert!(posts[1..].iter().all(|(path, body)| path == "/deepinfra/v1/openai/embeddings"
        && *body == json!({"model":"https://outside.invalid/mapped","input":["first","second"],"dimensions":2,"encoding_format":"float"})));
    task.abort();
}

#[tokio::test]
async fn huggingface_embedding_refuses_unroutable_inputs_and_redirects_but_reads_large_responses() {
    let (probe, origin, task) = launch().await;
    let without_token = HuggingFaceEmbeddings::fixture(
        "fixture/live".into(),
        "",
        crate::app::inference::transport::provider_transport().unwrap(),
        &origin,
    );
    assert!(matches!(
        without_token.resolve(None).await,
        Err(EmbeddingError::Credentials)
    ));
    for (model, dimensions) in [
        ("fixture/../live", None),
        ("fixture/live:router", None),
        ("fixture/live", Some(2)),
        ("fixture/staging:hf-inference", None),
        ("fixture/no-tags", None),
        ("fixture/redirect", None),
    ] {
        assert!(
            embed(&origin, model, "first", dimensions).await.is_err(),
            "{model}"
        );
    }
    assert_eq!(
        probe.asks.lock().unwrap().as_slice(),
        ["live", "staging", "no-tags", "redirect"]
    );
    assert!(probe.posts.lock().unwrap().is_empty());
    for input in ["bad", "redirect-post"] {
        assert!(embed(&origin, "fixture/live", input, None).await.is_err());
    }
    let large = embed(&origin, "fixture/live", "overflow", None)
        .await
        .unwrap();
    assert_eq!(large.vectors, vec![vec![1.0, 0.0], vec![0.0, 1.0]]);
    let mapped = embed(&origin, "fixture/big-catalog", "first", None)
        .await
        .unwrap();
    assert_eq!(mapped.vectors, large.vectors);
    let posts = probe.posts.lock().unwrap();
    assert_eq!(posts.len(), 4);
    assert_eq!(posts[3].0, "/deepinfra/v1/openai/embeddings");
    assert_eq!(posts[3].1["model"], "vendor/mapped");
    assert!(
        posts[..3].iter().all(
            |(path, _)| path == "/hf-inference/models/fixture/live/pipeline/feature-extraction"
        )
    );
    task.abort();
}
