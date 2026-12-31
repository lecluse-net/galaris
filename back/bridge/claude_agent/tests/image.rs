use base64::{Engine, engine::general_purpose::STANDARD};

use super::*;
use crate::app::inference::embedded_anthropic::ClaudeInputImage;

const PNG: &str =
    "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAACklEQVR4nGNgAAIAAAUAAen63NgAAAAASUVORK5CYII=";
const QUESTION: &str = "Describe the synthetic image in one sentence.";
const ANSWER: &str = "It is a synthetic pixel.";

#[tokio::test]
async fn image_turn_accepts_transient_steering_without_recording_the_media() {
    let root = scratch();
    let request = request();
    let binary = executable(
        &root.0,
        r#"
case "$prompt" in *'"type":"image"'*) ;; *) exit 93 ;; esac
printf '%s\n' '{"type":"result","subtype":"success","is_error":false,"result":"Synthetic image answer"}'
"#,
    );
    let configuration = || {
        ClaudeConfig::new(
            binary.clone(),
            root.0.clone(),
            "http://127.0.0.1:12345".parse().unwrap(),
            "provider/model:v1".into(),
            ClaudeGrant::new(request.run_id, request.llm_id, SCOPED_CREDENTIAL.into()),
        )
        .unwrap()
        .with_chat_image(ClaudeInputImage::new("image/png", STANDARD.decode(PNG).unwrap()).unwrap())
        .with_steering(SteeringSignal::default())
    };
    let ephemeral = ClaudeDriver::new(configuration());
    let mut stream = ephemeral.stream(request.clone());
    let Some(Ok(DriverEvent::Completed(completion))) = stream.next().await else {
        panic!("expected a completed transient image turn");
    };
    assert_eq!(completion.text, "Synthetic image answer");
    assert!(stream.next().await.is_none());
    assert_eq!(fs::read_dir(&root.0).unwrap().count(), 1);
    let receipt = SessionReceipt::default();
    let retained = ClaudeDriver::new(configuration().retain_text_session(None, receipt.clone()));
    assert!(matches!(
        retained.stream(request).next().await,
        Some(Err(InferenceError::Forbidden))
    ));
    assert!(receipt.take().is_none());
}

#[tokio::test]
#[ignore = "requires the pinned Claude Agent SDK bundled executable"]
async fn official_cli_transmits_one_png_and_cleans_the_workspace() {
    let root = scratch();
    let model = MockModel::start(SCOPED_CREDENTIAL, vec![Reply::Text(&[ANSWER])]).await;
    let mut request = request();
    request.prompt = QUESTION.into();
    request.history.clear();
    let binary = std::env::var_os("GALARIS_TEST_CLAUDE_CLI").expect("set the bundled CLI path");
    let image = ClaudeInputImage::new("image/png", STANDARD.decode(PNG).unwrap()).unwrap();
    let driver = ClaudeDriver::new(
        ClaudeConfig::new(
            binary.into(),
            root.0.clone(),
            model.url.clone(),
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

    let generations = model.verify();
    let body = &generations[0];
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
    assert_eq!(image.as_object().unwrap().len(), 2);
    // The pinned CLI now puts the cache boundary on its environment block.
    let environment = messages.last().unwrap();
    assert_eq!(environment["role"], "system");
    assert_eq!(environment["content"][0]["cache_control"]["type"], "ephemeral");
    assert_eq!(
        image["source"],
        json!({"type":"base64","media_type":"image/png","data":PNG})
    );
}
