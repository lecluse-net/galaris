use crate::app::inference::rig::{ModelDriver, Media};
use std::{
    io::{self, Write},
    sync::{Arc, Mutex},
};

use base64::{Engine, engine::general_purpose::STANDARD};
use tracing_subscriber::fmt::format::FmtSpan;

use super::*;

// Two synthetic solid-color 1×1 pixels.
const PNG: &str =
    "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAIAAACQd1PeAAAADElEQVR42mNgYNcCAAA8ADL1WO7iAAAAAElFTkSuQmCC";
pub(super) const JPEG: &str = concat!(
    "/9j/4AAQSkZJRgABAQAAAQABAAD/2wBDAAgGBgcGBQgHBwcJCQgKDBQNDAsLDBkSEw8UHRofHh0aHBwg",
    "JC4nICIsIxwcKDcpLDAxNDQ0Hyc5PTgyPC4zNDL/2wBDAQkJCQwLDBgNDRgyIRwhMjIyMjIyMjIyMjIy",
    "MjIyMjIyMjIyMjIyMjIyMjIyMjIyMjIyMjIyMjIyMjIyMjIyMjL/wAARCAABAAEDASIAAhEBAxEB/8QA",
    "FQABAQAAAAAAAAAAAAAAAAAAAAf/xAAUEAEAAAAAAAAAAAAAAAAAAAAA/8QAFQEBAQAAAAAAAAAAAAAA",
    "AAAAAwX/xAAUEQEAAAAAAAAAAAAAAAAAAAAA/9oADAMBAAIRAxEAPwCEAKIn/9k=",
);

const MODEL: &str = "gpt-4.1-mini";
const ANSWER: &str = "Image synthétique reçue.";

#[derive(Clone, Default)]
struct SpanCapture(Arc<Mutex<Vec<u8>>>);

impl Write for SpanCapture {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.0.lock().unwrap().write(bytes)
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[tokio::test]
async fn openai_responses_image_preserves_prompt_bytes_and_usage_without_content_telemetry() {
    let response = json!({
        "id":"resp_synthetic","object":"response","model":MODEL,
        "created_at":1,"status":"completed",
        "metadata":{"synthetic_echo":format!("data:image/png;base64,{PNG}")},
        "output":[{"type":"message","id":"msg_synthetic","role":"assistant","status":"completed",
            "content":[{"type":"output_text","text":ANSWER,"annotations":[]}]}],
        "usage":{"input_tokens":23,"output_tokens":7,"total_tokens":30,
            "input_tokens_details":{"cached_tokens":0},"output_tokens_details":{"reasoning_tokens":0}}
    });
    let fixture = event_stream(vec![
        json!({"type":"response.output_item.added","output_index":0,"item":{
            "type":"message","id":"msg_synthetic","role":"assistant","content":[]}}),
        json!({"type":"response.output_text.delta","item_id":"msg_synthetic","output_index":0,
            "content_index":0,"delta":ANSWER}),
        json!({"type":"response.output_item.done","output_index":0,"item":response["output"][0]}),
        json!({"type":"response.completed","response":response}),
    ]);
    let mut provider = sse_provider(fixture).await;
    let driver = driver(&provider, RigProtocol::OpenAiResponses, MODEL);
    assert!(driver.supports_image_input());
    let log = SpanCapture::default();
    let writer = log.clone();
    let subscriber = tracing_subscriber::fmt()
        .with_writer(move || writer.clone())
        .with_span_events(FmtSpan::NEW)
        .with_max_level(tracing::Level::TRACE)
        .without_time()
        .with_ansi(false)
        .finish();
    let _tracing = tracing::subscriber::set_default(subscriber);
    tracing::info!("synthetic image trace capture");

    for (media_type, encoded) in [("image/png", PNG), ("image/jpeg", JPEG)] {
        let bytes = STANDARD.decode(encoded).unwrap();
        let image = RigMedia::new(media_type, bytes.clone()).unwrap();
        let call = driver.physical_image_call_for(Uuid::new_v4(), image);
        let mut input = request();
        input.parameters.temperature = Some(0.0);
        let prompt = input.prompt.clone();
        let events = call
            .stream(input)
            .map(Result::unwrap)
            .collect::<Vec<_>>()
            .await;
        let Some(DriverEvent::Completed(result)) = events.last() else {
            panic!("missing image completion")
        };
        assert_eq!(result.text, ANSWER);
        assert_eq!(result.usage.input_tokens, 23);
        assert_eq!(result.usage.output_tokens, 7);
        assert!(
            events
                .iter()
                .any(|event| matches!(event, DriverEvent::Message(_)))
        );
        assert!(matches!(
            call.stream(request()).next().await,
            Some(Err(InferenceError::InvalidRequest(_)))
        ));

        let sent = provider.requests.try_recv().unwrap();
        assert_eq!(sent.path, "/v1/responses");
        assert_eq!(sent.body["model"], MODEL);
        assert_eq!(sent.body["temperature"], 0.0);
        assert_eq!(sent.body["max_output_tokens"], 64);
        assert_eq!(sent.body["store"], false);
        let parts = sent.body["input"]
            .as_array()
            .unwrap()
            .iter()
            .flat_map(|message| message["content"].as_array().unwrap())
            .collect::<Vec<_>>();
        let [earlier_user, earlier_answer, current_user, image] = parts.as_slice() else {
            panic!("unexpected number of provider content parts");
        };
        assert_eq!(earlier_user["text"], "Bonjour");
        assert_eq!(earlier_answer["text"], "Salut");
        assert_eq!(current_user["text"], prompt);
        assert_eq!(image["type"], "input_image");
        assert_eq!(image["detail"], "auto");
        let prefix = format!("data:{media_type};base64,");
        let image_data = image["image_url"]
            .as_str()
            .unwrap()
            .strip_prefix(&prefix)
            .unwrap();
        assert!(STANDARD.decode(image_data).unwrap() == bytes);
        assert!(provider.requests.try_recv().is_err());
    }

    let log = log.0.lock().unwrap();
    let log = std::str::from_utf8(&log).unwrap();
    assert!(log.contains("synthetic image trace capture"));
    assert!(!log.contains("data:image/"));
    assert!(!log.contains(PNG));
    assert!(!log.contains(JPEG));
    assert!(!log.contains("Réponds au tour actuel"));
}

#[tokio::test]
async fn groq_responses_admits_vision_models_and_streams_image_results() {
    let model = "qwen/qwen3.6-27b";
    let item = json!({"type":"message","id":"msg_synthetic","role":"assistant","status":"completed",
        "content":[{"type":"output_text","text":ANSWER,"annotations":[]}]
    });
    let fixture = event_stream(vec![
        json!({"type":"response.output_text.delta","item_id":"msg_synthetic","output_index":0,
            "content_index":0,"delta":ANSWER}),
        json!({"type":"response.output_item.done","output_index":0,"item":item}),
        json!({"type":"response.completed","response":{
            "id":"resp_synthetic","object":"response","model":model,"status":"completed",
            "output":[item],"usage":{"input_tokens":23,"output_tokens":7,"total_tokens":30}
        }}),
    ]);
    let mut provider = sse_provider(fixture).await;
    provider.base_url = provider.base_url.replacen("/v1", "/openai/v1", 1);
    let protocol = RigProtocol::for_provider("openai_compatible", Some("groq")).unwrap();
    assert!(!driver(&provider, protocol, "llama-3.1-8b-instant").supports_image_input());
    let driver = driver(&provider, protocol, model);
    assert!(driver.supports_image_input());
    let image = RigMedia::new("image/png", STANDARD.decode(PNG).unwrap()).unwrap();
    let call = driver.physical_image_call_for(Uuid::new_v4(), image);
    let events = call
        .stream(request())
        .map(Result::unwrap)
        .collect::<Vec<_>>()
        .await;
    let Some(DriverEvent::Completed(result)) = events.last() else {
        panic!("missing Groq completion");
    };
    assert_eq!(result.text, ANSWER);
    assert_eq!(result.usage.input_tokens, 23);
    assert_eq!(result.usage.output_tokens, 7);
    let sent = provider.requests.try_recv().unwrap();
    assert_eq!(sent.path, "/openai/v1/responses");
    assert_eq!(sent.headers["authorization"], "Bearer synthetic-key");
    let image = sent.body["input"]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|message| message["content"].as_array().unwrap())
        .find(|part| part["type"] == "input_image")
        .unwrap();
    assert_eq!(image["image_url"], format!("data:image/png;base64,{PNG}"));
}

#[tokio::test]
async fn unsupported_and_invalid_image_inputs_are_rejected_before_provider_http() {
    let mut provider = mock_provider(StatusCode::BAD_REQUEST, HeaderMap::new(), "{}".into()).await;
    let png = STANDARD.decode(PNG).unwrap();
    for (protocol, model) in [
        (RigProtocol::OpenAiChat, MODEL),
        (RigProtocol::Anthropic, "claude-sonnet-4-6"),
        (RigProtocol::OpenAiResponses, "gpt-3.5-turbo"),
        (RigProtocol::OpenAiResponses, "synthetic-unlisted-image-model"),
    ] {
        let driver = driver(&provider, protocol, model);
        assert!(!driver.supports_image_input(), "{model}");
        let image = RigMedia::new("image/png", png.clone()).unwrap();
        let call = driver.physical_image_call_for(Uuid::new_v4(), image);
        assert!(matches!(
            call.stream(request()).next().await,
            Some(Err(InferenceError::InvalidRequest(_)))
        ));
    }

    let driver = driver(&provider, RigProtocol::OpenAiResponses, MODEL);
    for (media_type, bytes) in [
        ("image/webp", png.clone()),
        ("image/jpeg", png.clone()),
        ("image/png", Vec::new()),
    ] {
        assert!(matches!(
            RigMedia::new(media_type, bytes),
            Err(InferenceError::InvalidRequest(_))
        ));
    }

    let mut large = png.clone();
    large.resize(20_000_001, 0);
    assert!(RigMedia::new("image/png", large).is_ok());

    let image = RigMedia::new("image/png", png).unwrap();
    let call = driver.physical_image_call_for(Uuid::new_v4(), image);
    let mut input = request();
    input.output = Output::Json {
        name: "synthetic".into(),
        schema: json!({"type":"object"}),
    };
    // The provider decides whether it can combine a schema and an image.
    assert!(provider.requests.try_recv().is_err());
    let response = call.stream(input).collect::<Vec<_>>().await;
    assert!(matches!(response.last(), Some(Err(_))));
    assert!(
        !response
            .iter()
            .any(|event| matches!(event, Ok(DriverEvent::Completed(_))))
    );
    let sent = provider.requests.try_recv().unwrap();
    assert_eq!(sent.body["text"]["format"]["name"], "synthetic");
    assert_eq!(sent.body["text"]["format"]["schema"]["type"], "object");
    let part = sent.body["input"]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|message| message["content"].as_array().unwrap())
        .find(|part| part["type"] == "input_image")
        .unwrap();
    assert_eq!(part["image_url"], format!("data:image/png;base64,{PNG}"));
    assert!(provider.requests.try_recv().is_err());
}
