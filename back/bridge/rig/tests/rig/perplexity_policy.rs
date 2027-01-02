use crate::app::inference::rig::{ModelDriver, PhysicalCall};
use super::*;

fn protocol() -> RigProtocol {
    RigProtocol::for_provider("openai_compatible", Some("perplexity")).unwrap()
}

#[tokio::test]
async fn perplexity_responses_preserves_python_controls_and_inlines_system_context() {
    let mut provider = mock_provider(StatusCode::BAD_REQUEST, HeaderMap::new(), "{}".into()).await;
    let driver = driver(&provider, protocol(), "sonar");
    for (effort, expected) in [
        (None, None),
        (Some(Value::Null), None),
        (Some(json!("none")), Some("none")),
        (Some(json!("minimal")), Some("low")),
        (Some(json!("low")), Some("low")),
        (Some(json!("medium")), Some("medium")),
        (Some(json!("high")), Some("high")),
        (Some(json!("xhigh")), Some("xhigh")),
        (Some(json!("max")), Some("max")),
    ] {
        let mut input = request();
        input.parameters.temperature = Some(0.4);
        input.parameters.top_p = Some(0.6);
        input.parameters.additional.extend([
            (
                "reasoning".into(),
                json!({"summary":"auto", "context":"compacted"}),
            ),
            ("top_logprobs".into(), json!(2)),
            ("store".into(), json!(true)),
            ("metadata".into(), json!({"purpose":"synthetic"})),
            ("user".into(), json!("synthetic user")),
            ("truncation".into(), json!("auto")),
            ("seed".into(), json!(47)),
            ("stop".into(), json!("synthetic end")),
            ("logprobs".into(), json!(true)),
            ("parallel_tool_calls".into(), json!(false)),
        ]);
        if let Some(effort) = effort {
            input
                .parameters
                .additional
                .insert("reasoning_effort".into(), effort);
        }
        let system_prompt = input.system_prompt.clone();
        driver.validate_request(&input).unwrap();
        assert!(matches!(
            driver.stream(input).next().await,
            Some(Err(InferenceError::Provider(_)))
        ));
        let sent = provider.requests.try_recv().unwrap();
        assert_eq!(sent.path, "/v1/responses");
        assert_eq!(sent.headers["authorization"], "Bearer synthetic-key");
        assert_eq!(sent.body["model"], "sonar");
        assert_eq!(sent.body["temperature"], 0.4);
        assert_eq!(sent.body["top_p"], 0.6);
        assert_eq!(sent.body["max_output_tokens"], 64);
        assert_eq!(sent.body["top_logprobs"], 2);
        assert_eq!(sent.body["store"], true);
        assert_eq!(sent.body["metadata"], json!({"purpose":"synthetic"}));
        assert_eq!(sent.body["user"], "synthetic user");
        assert_eq!(sent.body["truncation"], "auto");
        assert_eq!(sent.body["input"][0]["role"], "system");
        assert_eq!(sent.body["input"][0]["content"][0]["text"], system_prompt);
        assert_eq!(
            sent.body.get("reasoning"),
            expected.map(|value| json!({"effort":value})).as_ref()
        );
        for field in [
            "seed",
            "stop",
            "logprobs",
            "parallel_tool_calls",
            "reasoning_effort",
            "instructions",
        ] {
            assert!(sent.body.get(field).is_none(), "unexpected {field}");
        }
        assert!(provider.requests.try_recv().is_err());
    }
    let mut input = request();
    input
        .parameters
        .additional
        .insert("reasoning".into(), json!({"effort":{"invalid":true}}));
    assert!(matches!(
        driver.validate_request(&input),
        Err(InferenceError::InvalidRequest(_))
    ));
    assert!(provider.requests.try_recv().is_err());

    for (flat, expected) in [(None, "high"), (Some("none"), "none")] {
        let mut input = request();
        input.parameters.additional.insert(
            "reasoning".into(),
            json!({"effort":"high", "summary":"auto"}),
        );
        if let Some(flat) = flat {
            input
                .parameters
                .additional
                .insert("reasoning_effort".into(), json!(flat));
        }
        assert!(matches!(
            driver.stream(input).next().await,
            Some(Err(InferenceError::Provider(_)))
        ));
        assert_eq!(
            provider.requests.try_recv().unwrap().body["reasoning"],
            json!({"effort":expected})
        );
        assert!(provider.requests.try_recv().is_err());
    }
}

#[tokio::test]
async fn perplexity_chat_preserves_the_python_allowlist_and_never_sends_effort() {
    let mut provider = sse_provider(chat_fixture(false)).await;
    let driver = driver(&provider, protocol(), "sonar-deep-research")
        .alternate_chat()
        .unwrap();
    assert_eq!(driver.raw_reasoning_policy(), RawReasoningPolicy::Omit);
    for effort in [Value::Null, json!("high"), json!({"invalid":true})] {
        let mut input = request();
        input.parameters.temperature = Some(0.4);
        input.parameters.top_p = Some(0.6);
        input.parameters.additional.extend([
            ("reasoning_effort".into(), effort),
            ("reasoning".into(), json!({"effort":"low"})),
            ("stop".into(), json!("synthetic end")),
            ("frequency_penalty".into(), json!(0.1)),
            ("presence_penalty".into(), json!(0.2)),
            ("stream_options".into(), json!({"include_usage":true})),
            ("seed".into(), json!(47)),
            ("logprobs".into(), json!(true)),
            ("top_logprobs".into(), json!(2)),
            ("logit_bias".into(), json!({"1":5})),
            ("user".into(), json!("synthetic user")),
            ("parallel_tool_calls".into(), json!(true)),
            ("store".into(), json!(true)),
        ]);
        let prompt = input.prompt.clone();
        driver.validate_request(&input).unwrap();
        let events = driver.stream(input).collect::<Vec<_>>().await;
        let Some(Ok(DriverEvent::Completed(result))) = events.last() else {
            panic!("missing Chat result")
        };
        assert_eq!(result.text, "Réponse.");
        assert_eq!(result.usage.input_tokens, 12);
        assert_eq!(result.usage.output_tokens, 4);
        let sent = provider.requests.try_recv().unwrap();
        assert_eq!(sent.path, "/v1/chat/completions");
        assert_eq!(sent.headers["authorization"], "Bearer synthetic-key");
        assert_eq!(sent.body["model"], "sonar-deep-research");
        assert_eq!(
            sent.body["messages"].as_array().unwrap().last().unwrap()["content"],
            prompt
        );
        assert_eq!(sent.body["temperature"], 0.4);
        assert_eq!(sent.body["top_p"], 0.6);
        assert_eq!(sent.body["max_tokens"], 64);
        assert_eq!(sent.body["stop"], "synthetic end");
        assert_eq!(sent.body["frequency_penalty"], 0.1);
        assert_eq!(sent.body["presence_penalty"], 0.2);
        assert_eq!(sent.body["stream_options"], json!({"include_usage":true}));
        for field in [
            "reasoning",
            "reasoning_effort",
            "seed",
            "logprobs",
            "top_logprobs",
            "logit_bias",
            "user",
            "parallel_tool_calls",
            "store",
        ] {
            assert!(sent.body.get(field).is_none(), "unexpected {field}");
        }
        assert!(provider.requests.try_recv().is_err());
    }
}

#[tokio::test]
async fn perplexity_chat_keeps_tools_and_structured_format_on_the_wire() {
    let provider = mock_provider(StatusCode::BAD_REQUEST, HeaderMap::new(), "{}".into()).await;
    let driver = driver(&provider, protocol(), "sonar")
        .alternate_chat()
        .unwrap();
    chat_tools(provider, driver, false).await;
}

pub(super) async fn chat_tools(mut provider: Provider, driver: RigDriver, parallel: bool) {
    let schema = json!({"type":"object","properties":{"decision":{"type":"boolean"}},
            "required":["decision"],"additionalProperties":false});
    for (output, field) in [
        (
            Output::ToolJson {
                name: "final_result".into(),
                schema: schema.clone(),
            },
            "tools",
        ),
        (
            Output::Json {
                name: "final_result".into(),
                schema: schema.clone(),
            },
            "response_format",
        ),
    ] {
        let mut input = request();
        input.output = output;
        input
            .parameters
            .additional
            .insert("parallel_tool_calls".into(), json!(true));
        let call = driver.physical_call();
        assert!(matches!(
            call.stream(input).next().await,
            Some(Err(InferenceError::Provider(_)))
        ));
        assert_eq!(call.chat_fallback_status(), None);
        let sent = provider.requests.try_recv().unwrap();
        assert_eq!(sent.path, "/v1/chat/completions");
        assert_eq!(sent.body["stream_options"]["include_usage"], true);
        let projected = if field == "tools" {
            assert_eq!(sent.body["tools"][0]["function"]["name"], "final_result");
            &sent.body["tools"][0]["function"]["parameters"]
        } else {
            assert_eq!(
                sent.body["response_format"]["json_schema"]["name"],
                "final_result"
            );
            &sent.body["response_format"]["json_schema"]["schema"]
        };
        assert_eq!(projected["properties"], schema["properties"]);
        assert_eq!(
            sent.body.get("parallel_tool_calls"),
            (parallel && field == "tools").then_some(&Value::Bool(true))
        );
        assert!(provider.requests.try_recv().is_err());
    }
}

#[tokio::test]
async fn perplexity_responses_replays_the_portable_tool_without_provider_item_ids() {
    portable_tool(protocol(), "sonar").await;
}

pub(super) async fn portable_tool(protocol: RigProtocol, model: &str) {
    retry_tool(protocol, model, false).await;
}

pub(super) async fn retry_tool(protocol: RigProtocol, model: &str, encrypted: bool) {
    let fixture = |arguments: &str| {
        let items = [
            json!({"type":"reasoning","id":"rs_synthetic_provider","summary":[],
                "encrypted_content":"synthetic-private-state"}),
            json!({"type":"function_call","id":"fc_synthetic_provider","call_id":"call_synthetic_retry",
                "status":"completed","name":"final_result","arguments":arguments}),
        ];
        event_stream(vec![
            json!({"type":"response.output_item.done","output_index":0,"item":items[0]}),
            json!({"type":"response.output_item.done","output_index":1,"item":items[1]}),
            json!({"type":"response.completed","response":{
                "id":"resp_synthetic_provider","object":"response","model":model,
                "status":"completed","output":items,
                "usage":{"input_tokens":11,"output_tokens":4,"total_tokens":15}
            }}),
        ])
    };
    let mut invalid = sse_provider(fixture(r#"{"decision":"true"}"#)).await;
    let initial = driver(&invalid, protocol, model);
    let mut input = request();
    input.output = Output::Registered {
        spec: StructuredOutputSpec::specification(
            "galaris.process.binary-answer/v1",
            StructuredMode::Tool,
            serde_json::Map::new(),
        )
        .unwrap(),
    };
    input
        .parameters
        .additional
        .insert("parallel_tool_calls".into(), json!(false));
    let events = InferenceFacade::physical_stream(
        &initial,
        input.clone(),
        tokio_util::sync::CancellationToken::new(),
    )
    .collect::<Vec<_>>()
    .await;
    let [
        PhysicalAgentEvent::Result {
            retry: Some(retry), ..
        },
    ] = events.as_slice()
    else {
        panic!("expected a structured correction");
    };
    let trace = serde_json::to_string(retry).unwrap();
    assert!(trace.contains("rs_synthetic_provider") && trace.contains("fc_synthetic_provider"));
    retry.clone().apply_to(&mut input);
    let first = invalid.requests.try_recv().unwrap();
    assert_eq!(first.body["parallel_tool_calls"], false);

    let mut valid = sse_provider(fixture(r#"{"decision":true}"#)).await;
    let corrected = driver(&valid, protocol, model);
    let result = InferenceFacade::run(&corrected, input).await;
    assert!(result.success);
    assert_eq!(result.structured_output, Some(json!({"decision":true})));
    assert_eq!(result.usage.input_tokens, 11);
    assert_eq!(result.usage.output_tokens, 4);
    let sent = valid.requests.try_recv().unwrap();
    assert_eq!(sent.path, "/v1/responses");
    let items = sent.body["input"].as_array().unwrap();
    let reasoning = items.iter().find(|item| item["type"] == "reasoning");
    if encrypted {
        let reasoning = reasoning.unwrap();
        assert_eq!(reasoning["id"], "rs_synthetic_provider");
        assert_eq!(reasoning["encrypted_content"], "synthetic-private-state");
    } else {
        assert!(reasoning.is_none());
    }
    let replayed = items
        .iter()
        .find(|item| item["type"] == "function_call")
        .unwrap();
    assert_eq!(replayed["name"], "final_result");
    assert_eq!(replayed["call_id"], "call_synthetic_retry");
    assert_eq!(replayed["id"] == "fc_synthetic_provider", encrypted);
    let feedback = items
        .iter()
        .find(|item| item["type"] == "function_call_output")
        .unwrap();
    assert_eq!(feedback["call_id"], "call_synthetic_retry");
    assert!(feedback["output"].as_str().unwrap().contains("/decision"));
    assert!(valid.requests.try_recv().is_err());
}
