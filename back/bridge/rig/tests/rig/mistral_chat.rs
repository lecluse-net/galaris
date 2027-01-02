use crate::app::inference::rig::{ModelDriver, Media};
use base64::{Engine, engine::general_purpose::STANDARD};

use super::*;

const MODEL: &str = "mistral-small-latest";
const PIXTRAL: &str = "pixtral-12b";
const PNG: &str = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+a0AAAAABJRU5ErkJggg==";

async fn mistral_provider() -> Provider {
    let first = json!({
        "id":"mistral-fixture", "model":MODEL, "object":"chat.completion.chunk", "created":1,
        "choices":[{"index":0,"delta":{"role":"assistant","content":"Réponse locale."},"finish_reason":null}]
    });
    let last = json!({
        "id":"mistral-fixture", "model":MODEL, "object":"chat.completion.chunk", "created":1,
        "choices":[{"index":0,"delta":{},"finish_reason":"stop"}],
        "usage":{"prompt_tokens":12,"completion_tokens":4,"total_tokens":16}
    });
    // Mistral puts usage on the final content frame without requesting it.
    sse_provider(format!("data: {first}\n\ndata: {last}\n\ndata: [DONE]\n\n")).await
}

fn protocol() -> RigProtocol {
    RigProtocol::for_provider("openai_compatible", Some("mistral")).unwrap()
}

fn assert_completed(events: Vec<Result<DriverEvent, InferenceError>>) {
    let Some((Ok(DriverEvent::Completed(result)), events)) = events.split_last() else {
        panic!("missing Mistral completion");
    };
    assert!(!events.is_empty());
    assert!(
        events
            .iter()
            .all(|event| matches!(event, Ok(DriverEvent::Message(_))))
    );
    assert_eq!(result.text, "Réponse locale.");
    assert_eq!(result.usage.input_tokens, 12);
    assert_eq!(result.usage.output_tokens, 4);
}

#[tokio::test]
async fn mistral_chat_preserves_the_python_effort_and_control_policy() {
    let mut provider = mistral_provider().await;
    let driver = driver(&provider, protocol(), MODEL);
    for (requested, wire) in [
        (None, Value::Null),
        (Some("none"), json!("none")),
        (Some("minimal"), json!("high")),
        (Some("low"), json!("high")),
        (Some("medium"), json!("high")),
        (Some("high"), json!("high")),
        (Some("xhigh"), json!("high")),
        (Some("max"), json!("high")),
    ] {
        let mut input = request();
        input.parameters.temperature = Some(0.3);
        input.parameters.top_p = Some(0.7);
        input.parameters.additional.extend([
            ("user".into(), json!("fixture")),
            ("seed".into(), json!(17)),
            ("logit_bias".into(), json!({"1":2})),
            ("logprobs".into(), json!(true)),
            ("top_logprobs".into(), json!(1)),
            ("stream_options".into(), json!({"include_usage":true})),
            ("stop".into(), json!(["synthetic end"])),
            ("presence_penalty".into(), json!(0.2)),
            ("frequency_penalty".into(), json!(0.1)),
            ("parallel_tool_calls".into(), json!(true)),
        ]);
        if let Some(requested) = requested {
            input
                .parameters
                .additional
                .insert("reasoning_effort".into(), json!(requested));
        }
        driver.validate_request(&input).unwrap();
        assert_completed(driver.stream(input).collect().await);
        let sent = provider.requests.try_recv().unwrap();
        assert_eq!(sent.path, "/v1/chat/completions");
        assert_eq!(sent.headers["authorization"], "Bearer synthetic-key");
        assert_eq!(sent.body["model"], MODEL);
        assert_eq!(sent.body["reasoning_effort"], wire, "{requested:?}");
        assert_eq!(sent.body["max_tokens"], 64);
        assert_eq!(sent.body["temperature"], 0.3);
        assert_eq!(sent.body["top_p"], 0.7);
        assert_eq!(sent.body["stop"], json!(["synthetic end"]));
        assert_eq!(sent.body["presence_penalty"], 0.2);
        assert_eq!(sent.body["frequency_penalty"], 0.1);
        for field in [
            "user",
            "seed",
            "random_seed",
            "logit_bias",
            "logprobs",
            "top_logprobs",
            "stream_options",
            "parallel_tool_calls",
            "prompt_mode",
        ] {
            assert!(sent.body.get(field).is_none(), "unexpected {field}");
        }
    }
    let mut input = request();
    input
        .parameters
        .additional
        .insert("reasoning_effort".into(), json!("invalid"));
    assert!(matches!(
        driver.validate_request(&input),
        Err(InferenceError::InvalidRequest(_))
    ));
    assert!(provider.requests.try_recv().is_err());
}

#[tokio::test]
async fn mistral_chat_keeps_parallel_tool_control_with_a_result_tool() {
    let mut provider = sse_provider(structured_tool_stream(r#"{"decision": true}"#)).await;
    let driver = driver(&provider, protocol(), MODEL);
    let mut input = request();
    input.output = Output::ToolJson {
        name: "final_result".into(),
        schema: json!({"type":"object","properties":{"decision":{"type":"boolean"}},
            "required":["decision"],"additionalProperties":false}),
    };
    input
        .parameters
        .additional
        .insert("parallel_tool_calls".into(), json!(false));
    let events = driver.stream(input).collect::<Vec<_>>().await;
    let Some((Ok(DriverEvent::Completed(result)), messages)) = events.split_last() else {
        panic!("missing Mistral tool result");
    };
    assert!(messages.iter().all(|event| matches!(event,
        Ok(DriverEvent::Message(message)) if message.message_type == MessageType::Text)));
    assert_eq!(result.structured_output, Some(json!({"decision":true})));
    let sent = provider.requests.try_recv().unwrap();
    assert_eq!(sent.body["parallel_tool_calls"], false);
    assert_eq!(sent.body["tools"][0]["function"]["name"], "final_result");
    assert!(provider.requests.try_recv().is_err());
}

#[tokio::test]
async fn mistral_chat_vision_sends_image_data_only_to_vision_models() {
    let mut provider = mistral_provider().await;
    let text_only = driver(&provider, protocol(), "codestral-latest");
    let driver = driver(&provider, protocol(), PIXTRAL);
    let image = || RigMedia::new("image/png", STANDARD.decode(PNG).unwrap()).unwrap();
    assert!(!text_only.supports_image_input());
    let call = text_only.physical_image_call_for(Uuid::new_v4(), image());
    assert!(matches!(
        call.stream(request()).next().await,
        Some(Err(InferenceError::InvalidRequest(_)))
    ));
    assert!(provider.requests.try_recv().is_err());

    assert!(driver.supports_image_input());
    let call = driver.physical_image_call_for(Uuid::new_v4(), image());
    let input = request();
    let prompt = input.prompt.clone();
    assert_completed(call.stream(input).collect().await);
    let sent = provider.requests.try_recv().unwrap();
    assert_eq!(sent.path, "/v1/chat/completions");
    assert_eq!(sent.body["model"], PIXTRAL);
    let parts = sent.body["messages"].as_array().unwrap().last().unwrap()["content"]
        .as_array()
        .unwrap();
    assert_eq!(parts[0], json!({"type":"text","text":prompt}));
    assert_eq!(parts[1]["type"], "image_url");
    assert_eq!(
        parts[1]["image_url"]["url"],
        format!("data:image/png;base64,{PNG}")
    );
    assert!(provider.requests.try_recv().is_err());
}
