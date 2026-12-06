use std::sync::Mutex;

use axum::{Json, Router, extract::State, http::HeaderMap, routing::post};
use base64::{Engine, engine::general_purpose::STANDARD};

use super::*;
use crate::app::llm::embedded_anthropic::ClaudeInputImage;

const PNG: &str =
    "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAACklEQVR4nGNgAAIAAAUAAen63NgAAAAASUVORK5CYII=";
const QUESTION: &str = "Describe the synthetic image in one sentence.";
const ANSWER: &str = "It is a synthetic pixel.";

#[derive(Default)]
struct Probe {
    generations: Mutex<Vec<(bool, Value)>>,
}

#[tokio::test]
#[ignore = "requires the pinned Claude Agent SDK bundled executable"]
async fn official_cli_transmits_one_png_and_cleans_the_workspace() {
    let root = scratch();
    let probe = Arc::new(Probe::default());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let gateway = Url::parse(&format!("http://{}", listener.local_addr().unwrap())).unwrap();
    let app = Router::new()
        .route("/v1/messages", post(capture_generation))
        .route(
            "/v1/messages/count_tokens",
            post(|| async { Json(json!({"input_tokens":11})) }),
        )
        .with_state(probe.clone());
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

    let mut request = request();
    request.prompt = QUESTION.into();
    request.history.clear();
    let binary = std::env::var_os("GALARIS_TEST_CLAUDE_CLI").expect("set the bundled CLI path");
    let image = ClaudeInputImage::new("image/png", STANDARD.decode(PNG).unwrap()).unwrap();
    let driver = ClaudeDriver::new(
        ClaudeConfig::new(
            binary.into(),
            root.0.clone(),
            gateway,
            WIRE_MODEL.into(),
            ClaudeGrant::new(request.run_id, request.llm_id, SCOPED_CREDENTIAL.into()),
        )
        .unwrap()
        .with_chat_image(image),
    );
    let events = timeout(
        Duration::from_secs(30),
        driver.stream(request).collect::<Vec<_>>(),
    )
    .await;
    server.abort();
    let events = events.expect("pinned CLI image qualification deadline");
    let (terminal, messages) = events.split_last().expect("Claude returned no result");
    let Ok(DriverEvent::Completed(completion)) = terminal else {
        panic!("expected a completed Claude image turn");
    };
    assert_eq!(completion.text, ANSWER);
    assert_eq!(completion.usage.output_tokens, 4);
    let text: String = messages
        .iter()
        .map(|event| match event {
            Ok(DriverEvent::Message(message)) if message.message_type == MessageType::Text => {
                message.content.as_str()
            }
            _ => panic!("expected only text before the image turn result"),
        })
        .collect();
    assert_eq!(text, ANSWER);
    assert_eq!(fs::read_dir(&root.0).unwrap().count(), 0);

    let generations = probe.generations.lock().unwrap();
    let [(scoped, body)] = generations.as_slice() else {
        panic!("expected exactly one native image generation")
    };
    assert!(*scoped);
    assert_eq!(body["model"], WIRE_MODEL);
    assert_eq!(body["stream"], true);
    assert!(body["tools"].is_null() || body["tools"] == json!([]));
    let messages = body["messages"].as_array().unwrap();
    let images: Vec<_> = messages
        .iter()
        .flat_map(|message| {
            message["content"]
                .as_array()
                .into_iter()
                .flatten()
                .filter(|block| matches!(block["type"].as_str(), Some("image" | "document")))
                .map(move |block| (message, block))
        })
        .collect();
    let [(message, image)] = images.as_slice() else {
        panic!("expected exactly one native media block")
    };
    assert_eq!(message["role"], "user");
    assert!(message["content"].as_array().unwrap().iter().any(|block| {
        block["type"] == "text"
            && block["text"]
                .as_str()
                .is_some_and(|text| text.contains(QUESTION))
    }));
    assert_eq!(image["type"], "image");
    assert_eq!(image.as_object().unwrap().len(), 3);
    assert_eq!(image["cache_control"]["type"], "ephemeral");
    assert_eq!(
        image["source"],
        json!({"type":"base64","media_type":"image/png","data":PNG})
    );
}

async fn capture_generation(
    State(probe): State<Arc<Probe>>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> ([(&'static str, &'static str); 1], String) {
    let scoped = headers
        .get("x-api-key")
        .and_then(|value| value.to_str().ok())
        == Some(SCOPED_CREDENTIAL);
    probe.generations.lock().unwrap().push((scoped, body));
    let frames = [
        json!({"type":"message_start","message":{"type":"message","id":"msg_synthetic_png",
            "role":"assistant","model":WIRE_MODEL,"content":[],"stop_reason":null,"stop_sequence":null,
            "usage":{"input_tokens":11,"output_tokens":0}}}),
        json!({"type":"content_block_start","index":0,"content_block":{"type":"text","text":""}}),
        json!({"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":ANSWER}}),
        json!({"type":"content_block_stop","index":0}),
        json!({"type":"message_delta","delta":{"stop_reason":"end_turn","stop_sequence":null},"usage":{"output_tokens":4}}),
        json!({"type":"message_stop"}),
    ];
    let wire = frames
        .iter()
        .map(|event| {
            format!(
                "event: {}\ndata: {event}\n\n",
                event["type"].as_str().unwrap()
            )
        })
        .collect();
    ([("content-type", "text/event-stream")], wire)
}
