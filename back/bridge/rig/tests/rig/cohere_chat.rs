use crate::app::inference::rig::ModelDriver;
use super::*;

const REASONING: &str = "command-a-reasoning-08-2025";
const CHAT: &str = "command-a-03-2025";

fn cohere_driver(provider: &Provider, model: &str) -> RigDriver {
    let origin = provider.base_url.strip_suffix("/v1").unwrap();
    RigDriver::new(RigProviderSettings {
        protocol: RigProtocol::for_provider("openai_compatible", Some("cohere")).unwrap(),
        base_url: format!("{origin}/compatibility/v1/"),
        api_key: "synthetic-cohere-key".into(),
        model: model.into(),
    })
    .unwrap()
}

#[tokio::test]
async fn cohere_chat_preserves_supported_controls_and_usage_without_requesting_stream_usage() {
    let first = json!({
        "id":"cohere-fixture", "model":REASONING, "object":"chat.completion.chunk", "created":1,
        "choices":[{"index":0,"delta":{"role":"assistant","content":"Réponse locale."},"finish_reason":null}]
    });
    let last = json!({
        "id":"cohere-fixture", "model":REASONING, "object":"chat.completion.chunk", "created":1,
        "choices":[{"index":0,"delta":{},"finish_reason":"stop"}],
        "usage":{"prompt_tokens":12,"completion_tokens":4,"total_tokens":16}
    });
    let mut provider =
        sse_provider(format!("data: {first}\n\ndata: {last}\n\ndata: [DONE]\n\n")).await;

    let efforts = [
        (None, None),
        (Some(Value::Null), None),
        (Some(json!("none")), Some("none")),
        (Some(json!("minimal")), Some("high")),
        (Some(json!("low")), Some("high")),
        (Some(json!("medium")), Some("high")),
        (Some(json!("high")), Some("high")),
        (Some(json!("xhigh")), Some("high")),
        (Some(json!("max")), Some("high")),
    ];
    for (model, cases) in [
        (REASONING, efforts.to_vec()),
        (
            CHAT,
            vec![
                (Some(json!("high")), None),
                (Some(json!({"invalid":true})), None),
            ],
        ),
        (
            "command-a-REASONING-synthetic",
            vec![(Some(json!("high")), None)],
        ),
    ] {
        let driver = cohere_driver(&provider, model);
        for (requested, expected) in cases {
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
                    .insert("reasoning_effort".into(), requested);
            }
            driver.validate_request(&input).unwrap();
            let events = driver.stream(input).collect::<Vec<_>>().await;
            let Some((Ok(DriverEvent::Completed(result)), messages)) = events.split_last() else {
                panic!("missing Cohere completion for {model}");
            };
            assert!(
                messages
                    .iter()
                    .all(|event| matches!(event, Ok(DriverEvent::Message(_))))
            );
            assert!(messages.iter().any(|event| matches!(event,
                Ok(DriverEvent::Message(message)) if message.content == "Réponse locale.")));
            assert_eq!(result.text, "Réponse locale.");
            assert_eq!(result.finish_reason.as_deref(), Some("stop"));
            assert_eq!(result.usage.input_tokens, 12);
            assert_eq!(result.usage.output_tokens, 4);
            let sent = provider.requests.try_recv().unwrap();
            assert_eq!(sent.path, "/compatibility/v1/chat/completions");
            assert_eq!(sent.headers["authorization"], "Bearer synthetic-cohere-key");
            assert_eq!(sent.body["model"], model);
            assert_eq!(sent.body["messages"].as_array().unwrap().len(), 4);
            assert_eq!(
                sent.body["messages"][3]["content"],
                "Réponds au tour actuel"
            );
            assert_eq!(sent.body["max_tokens"], 64);
            assert_eq!(sent.body["temperature"], 0.3);
            assert_eq!(sent.body["top_p"], 0.7);
            assert_eq!(sent.body["seed"], 17);
            assert_eq!(sent.body["stop"], json!(["synthetic end"]));
            assert_eq!(sent.body["presence_penalty"], 0.2);
            assert_eq!(sent.body["frequency_penalty"], 0.1);
            assert_eq!(
                sent.body.get("reasoning_effort").and_then(Value::as_str),
                expected
            );
            for field in [
                "user",
                "logit_bias",
                "logprobs",
                "top_logprobs",
                "stream_options",
                "parallel_tool_calls",
                "reasoning",
                "max_completion_tokens",
            ] {
                assert!(sent.body.get(field).is_none(), "unexpected {field}");
            }
        }
    }

    let mut input = request();
    input
        .parameters
        .additional
        .insert("reasoning_effort".into(), json!("invalid"));
    assert!(matches!(
        cohere_driver(&provider, REASONING).validate_request(&input),
        Err(InferenceError::InvalidRequest(_))
    ));
    assert!(provider.requests.try_recv().is_err());
}

#[tokio::test]
async fn cohere_chat_keeps_the_result_tool_but_drops_parallel_tool_control() {
    let mut provider = sse_provider(structured_tool_stream(r#"{"decision": true}"#)).await;
    let driver = cohere_driver(&provider, REASONING);
    let mut input = request();
    input.output = Output::ToolJson {
        name: "final_result".into(),
        schema: json!({"type":"object","properties":{"decision":{"type":"boolean"}},
            "required":["decision"],"additionalProperties":false}),
    };
    input.parameters.additional.extend([
        ("parallel_tool_calls".into(), json!(true)),
        ("reasoning_effort".into(), json!("low")),
    ]);
    let events = driver.stream(input).collect::<Vec<_>>().await;
    let Some(Ok(DriverEvent::Completed(result))) = events.last() else {
        panic!("missing Cohere tool result");
    };
    assert_eq!(result.structured_output, Some(json!({"decision":true})));
    let sent = provider.requests.try_recv().unwrap();
    assert_eq!(sent.body["tools"][0]["function"]["name"], "final_result");
    assert_eq!(sent.body["reasoning_effort"], "high");
    assert!(sent.body.get("parallel_tool_calls").is_none());
    assert!(provider.requests.try_recv().is_err());
}
