use crate::app::inference::rig::ModelDriver;
use super::*;

#[tokio::test]
async fn deepseek_wire_conforms_to_the_model_policy_in_both_protocols() {
    let provider_code =
        crate::app::llm::provider_catalog::by_endpoint("https://api.deepseek.com/v1/").unwrap();
    assert_eq!(provider_code.code, "deepseek");
    assert_eq!(provider_code.auth_type, "api_key");
    assert_eq!(provider_code.models_dev_id, Some("deepseek"));
    assert_eq!(provider_code.capabilities, ["chat"]);
    let mut provider = mock_provider(StatusCode::BAD_REQUEST, HeaderMap::new(), "{}".into()).await;
    for responses in [false, true] {
        let protocol = if responses {
            RigProtocol::for_provider("openai_compatible", Some("deepseek")).unwrap()
        } else {
            RigProtocol::Compatible {
                dialect: &wire::DEEPSEEK,
                responses: false,
            }
        };
        for (model, asked, expected, sampling) in [
            ("deepseek-v4-pro", "minimal", Some("low"), false),
            ("deepseek-v4-flash", "medium", Some("high"), false),
            ("deepseek-v4-pro", "xhigh", Some("max"), false),
            ("deepseek-v4-unknown", "none", Some("none"), true),
            ("deepseek-v4-pro", "default", None, false),
            ("deepseek-chat", "high", None, true),
            ("deepseek-reasoner", "none", None, false),
            ("deepseek-r1", "low", None, false),
            ("deepseek-r1-distill", "none", None, false),
            ("r1", "unsupported", None, false),
            (
                "deepseek-v4-pro",
                "flat-null",
                responses.then_some("high"),
                false,
            ),
            ("deepseek-v4.1-flash", "bad", None, true),
        ] {
            let client = driver(&provider, protocol, model);
            let mut input = request();
            input.parameters.temperature = Some(0.25);
            input.parameters.top_p = Some(0.5);
            input.parameters.additional = json!({
                "user":"private", "metadata":{"fixture":1}, "seed":13, "logit_bias":{"1":1},
                "parallel_tool_calls":true,"presence_penalty":0.5,"logprobs":true,"stop":"end"
            })
            .as_object()
            .unwrap()
            .clone();
            if asked != "default" {
                input
                    .parameters
                    .additional
                    .insert("reasoning".into(), json!({"summary":"auto","effort":asked}));
            }
            if asked == "flat-null" {
                input
                    .parameters
                    .additional
                    .insert("reasoning_effort".into(), Value::Null);
                input
                    .parameters
                    .additional
                    .insert("reasoning".into(), json!({"effort":"high"}));
            }
            client.validate_request(&input).unwrap();
            let events = client.stream(input).collect::<Vec<_>>().await;
            assert!(matches!(
                events.as_slice(),
                [Err(InferenceError::Provider(_))]
            ));
            let sent = provider.requests.try_recv().unwrap();
            let body = &sent.body;
            assert_eq!(body["model"], model);
            assert_eq!(body.get("temperature").is_some(), sampling, "{body}");
            assert_eq!(body.get("top_p").is_some(), sampling, "{body}");
            assert_eq!(body.get("stop").is_some(), !responses, "{body}");
            for key in [
                "user",
                "seed",
                "metadata",
                "logit_bias",
                "parallel_tool_calls",
            ] {
                assert!(body.get(key).is_none(), "{key} in {body}");
            }
            for key in ["presence_penalty", "logprobs"] {
                assert_eq!(
                    body.get(key).is_some(),
                    sampling && !responses,
                    "{key} in {body}"
                );
            }
            if responses {
                assert_eq!(sent.path, "/v1/responses");
                assert_eq!(
                    body.get("reasoning").cloned(),
                    expected.map(|effort| json!({"effort":effort})),
                    "{body}"
                );
                assert!(body.get("thinking").is_none());
                assert!(body.get("reasoning_effort").is_none());
            } else {
                assert_eq!(sent.path, "/v1/chat/completions");
                assert!(body.get("reasoning").is_none());
                assert_eq!(
                    body.get("thinking").cloned(),
                    expected.map(|e| json!({"type":if e=="none"{"disabled"}else{"enabled"}})),
                    "{body}"
                );
                assert_eq!(
                    body.get("reasoning_effort").and_then(Value::as_str),
                    expected.filter(|e| *e != "none")
                );
            }
            assert!(provider.requests.try_recv().is_err());
        }
        let client = driver(&provider, protocol, "deepseek-v4-pro");
        let mut input = request();
        input
            .parameters
            .additional
            .insert("reasoning_effort".into(), json!("unsupported"));
        assert!(client.validate_request(&input).is_err());
        assert!(provider.requests.try_recv().is_err());
    }
}

#[tokio::test]
async fn deepseek_responses_replays_tool_corrections_without_private_reasoning_ids() {
    let protocol = RigProtocol::for_provider("openai_compatible", Some("deepseek")).unwrap();
    super::perplexity_policy::portable_tool(protocol, "deepseek-chat").await;
}

#[tokio::test]
async fn deepseek_v4_forced_output_and_thinking_follow_the_selected_endpoint() {
    let mut provider = mock_provider(StatusCode::BAD_REQUEST, HeaderMap::new(), "{}".into()).await;
    let protocol = RigProtocol::for_provider("openai_compatible", Some("deepseek")).unwrap();
    let client = driver(&provider, protocol, "deepseek-v4-pro");
    let chat = driver(
        &provider,
        RigProtocol::Compatible {
            dialect: &wire::DEEPSEEK,
            responses: false,
        },
        "deepseek-v4-pro",
    );
    let mut input = request();
    input.output = Output::ToolJson {
        name: "final_result".into(),
        schema: json!({"type":"object","properties":{"decision":{"type":"boolean"}},"required":["decision"]}),
    };
    assert!(matches!(
        chat.validate_request(&input),
        Err(InferenceError::InvalidRequest(_))
    ));
    assert!(!InferenceFacade::run(&chat, input.clone()).await.success);
    assert!(provider.requests.try_recv().is_err());
    client.validate_request(&input).unwrap();
    let _ = client.stream(input.clone()).collect::<Vec<_>>().await;
    let sent = provider.requests.try_recv().unwrap();
    assert_eq!(sent.path, "/v1/responses");
    assert_eq!(sent.body["tools"][0]["name"], "final_result");
    assert_eq!(sent.body["tool_choice"], "required");
    input
        .parameters
        .additional
        .insert("thinking".into(), json!({"type":"disabled"}));
    let mut automatic = chat.completion_request(input.clone(), None, None).unwrap();
    assert!(!automatic.tools.is_empty());
    automatic.tool_choice = Some(ToolChoice::Auto);
    let prepare = text_options(chat.protocol).prepare;
    prepare(
        Some("deepseek-v4-pro"),
        false,
        &mut automatic,
        &mut serde_json::Map::new(),
    )
    .unwrap();
    assert!(matches!(automatic.tool_choice, Some(ToolChoice::Auto)));
    automatic.tool_choice = Some(ToolChoice::Specific {
        function_names: vec![ToolName::new("final_result".to_owned()).unwrap()],
    });
    assert!(
        prepare(
            Some("deepseek-v4-pro"),
            false,
            &mut automatic,
            &mut serde_json::Map::new(),
        )
        .is_err()
    );
    client.validate_request(&input).unwrap();
    let _ = client.stream(input).collect::<Vec<_>>().await;
    let sent = provider.requests.try_recv().unwrap();
    assert_eq!(sent.body["reasoning"]["effort"], "none");
    assert_eq!(sent.body["tools"][0]["name"], "final_result");
    assert_eq!(
        sent.body["tools"][0]["parameters"]["required"],
        json!(["decision"])
    );

    // Prompted output must preserve reasoning without injecting a required tool.
    // The local validator must still reject a string in place of a boolean.
    const MODEL: &str = "deepseek-v4-pro";
    for (answer, accepted) in [
        (r#"{"decision":"true"}"#, false),
        (r#"{"decision":true}"#, true),
    ] {
        let mut provider = sse_provider(responses_text_stream(MODEL, answer)).await;
        let client = driver(&provider, protocol, MODEL);
        let mut input = request();
        input.output = Output::Registered {
            spec: StructuredOutputSpec::specification(
                "galaris.process.binary-answer/v1",
                StructuredMode::Prompted,
                Default::default(),
            )
            .unwrap(),
        };
        input
            .parameters
            .additional
            .insert("reasoning_effort".into(), json!("high"));
        let result = InferenceFacade::run(&client, input).await;
        let sent = provider.requests.try_recv().unwrap();
        assert_eq!(sent.path, "/v1/responses");
        assert_eq!(sent.body["reasoning"]["effort"], "high");
        assert!(sent.body.get("tool_choice").is_none());
        assert_eq!(result.success, accepted);
        assert_eq!(
            result.structured_output,
            accepted.then(|| json!({"decision":true}))
        );
        assert!(provider.requests.try_recv().is_err());
    }
}
