use std::{
    convert::Infallible,
    future::pending,
    sync::atomic::{AtomicUsize, Ordering},
};

use axum::{
    Json, Router,
    body::{Body, Bytes},
    extract::State,
    http::HeaderMap,
    routing::post,
};
use tokio_util::sync::CancellationToken;

use super::*;

const PARTIAL: &str = "Synthetic partial answer";

#[derive(Default)]
struct Probe {
    requests: AtomicUsize,
    disconnected: CancellationToken,
}

struct ResponseGuard(CancellationToken);

impl Drop for ResponseGuard {
    fn drop(&mut self) {
        self.0.cancel();
    }
}

#[tokio::test]
#[ignore = "requires the pinned Claude Agent SDK bundled executable"]
async fn official_cli_confirms_interrupt_of_an_active_provider_stream() {
    expect_confirmed_interrupt(true).await;
}

#[tokio::test]
#[ignore = "requires the pinned Claude Agent SDK bundled executable"]
async fn official_cli_confirms_interrupt_without_a_retained_session() {
    expect_confirmed_interrupt(false).await;
}

async fn expect_confirmed_interrupt(retain_session: bool) {
    let probe = Arc::new(Probe::default());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let gateway = Url::parse(&format!("http://{}", listener.local_addr().unwrap())).unwrap();
    let app = Router::new()
        .route("/v1/messages", post(blocked_generation))
        .route(
            "/v1/messages/count_tokens",
            post(|| async { Json(json!({"input_tokens":11})) }),
        )
        .with_state(Arc::clone(&probe));
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

    let root = scratch();
    let request = request();
    let binary = std::env::var_os("GALARIS_TEST_CLAUDE_CLI").expect("set the bundled CLI path");
    let steering = SteeringSignal::default();
    let receipt = SessionReceipt::default();
    let mut config = ClaudeConfig::new(
        binary.into(),
        root.0.clone(),
        gateway,
        WIRE_MODEL.into(),
        ClaudeGrant::new(request.run_id, request.llm_id, SCOPED_CREDENTIAL.into()),
    )
    .unwrap();
    if retain_session {
        config = config.retain_text_session(None, receipt.clone());
    }
    let driver = ClaudeDriver::new(config.with_steering(steering.clone()));
    timeout(Duration::from_secs(30), async {
        let mut events = driver.stream(request);
        let first = events.next().await.expect("partial provider event");
        assert_eq!(message(first).content, PARTIAL);
        assert_eq!(probe.requests.load(Ordering::Acquire), 1);
        assert!(!steering.confirmed());
        steering.request();
        steering.request();
        assert!(matches!(
            events.next().await,
            Some(Err(InferenceError::Cancelled))
        ));
        assert!(steering.confirmed());
        assert!(events.next().await.is_none());
        assert!(receipt.take().is_none());
        probe.disconnected.cancelled().await;
        assert_eq!(probe.requests.load(Ordering::Acquire), 1);
    })
    .await
    .expect("pinned CLI interrupt qualification deadline");
    server.abort();
}

async fn blocked_generation(
    State(probe): State<Arc<Probe>>,
    headers: HeaderMap,
    Json(request): Json<Value>,
) -> ([(&'static str, &'static str); 1], Body) {
    assert!(
        headers
            .get("x-api-key")
            .and_then(|value| value.to_str().ok())
            == Some(SCOPED_CREDENTIAL)
    );
    assert_eq!(request["stream"], true);
    assert!(request["tools"].as_array().is_none_or(Vec::is_empty));
    probe.requests.fetch_add(1, Ordering::AcqRel);
    let frames = [
        json!({"type":"message_start","message":{"type":"message","id":"msg_synthetic_interrupt",
            "role":"assistant","model":WIRE_MODEL,"content":[],"stop_reason":null,"stop_sequence":null,
            "usage":{"input_tokens":11,"output_tokens":0}}}),
        json!({"type":"content_block_start","index":0,"content_block":{"type":"text","text":""}}),
        json!({"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":PARTIAL}}),
    ];
    let chunk: String = frames
        .iter()
        .map(|frame| {
            format!(
                "event: {}\ndata: {frame}\n\n",
                frame["type"].as_str().unwrap()
            )
        })
        .collect();
    let body = async_stream::stream! {
        let _guard = ResponseGuard(probe.disconnected.clone());
        yield Ok::<_, Infallible>(Bytes::from(chunk));
        pending::<()>().await;
    };
    (
        [("content-type", "text/event-stream")],
        Body::from_stream(body),
    )
}
