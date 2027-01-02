use crate::app::inference::rig::ModelDriver;
use super::*;

const MODEL: &str = "openai/gpt-oss-120b";

#[test]
fn together_registration_keeps_the_legacy_endpoint_and_chat_transport() {
    use crate::app::llm::provider_catalog::{by_code, by_endpoint};

    let profile = by_code("together").unwrap();
    assert_eq!(profile.provider_type, "openai_compatible");
    assert_eq!(profile.auth_type, "api_key");
    assert_eq!(profile.display_name, "Together AI");
    assert_eq!(profile.base_url, "https://api.together.xyz/v1");
    assert_eq!(
        profile.token_url,
        Some("https://api.together.ai/settings/api-keys")
    );
    assert_eq!(
        profile.documentation_url,
        "https://docs.together.ai/docs/quickstart"
    );
    assert_eq!((profile.icon, profile.color), ("groups", "purple"));
    assert_eq!(profile.models_dev_id, Some("togetherai"));
    assert_eq!(profile.capabilities, ["chat"]);
    assert!(!profile.supports_transcription);
    assert!(
        by_endpoint(" HTTPS://API.TOGETHER.XYZ/V1/ ")
            .is_some_and(|matched| std::ptr::eq(profile, matched))
    );
    assert!(by_endpoint("https://api.together.xyz/v2").is_none());
    let protocol = RigProtocol::for_provider(profile.provider_type, Some(profile.code)).unwrap();
    assert!(
        matches!(protocol, RigProtocol::Compatible { dialect, responses: false }
        if dialect == &wire::TOGETHER)
    );
    assert!(
        RigDriver::new(RigProviderSettings {
            protocol,
            base_url: profile.base_url.into(),
            api_key: String::new(),
            model: MODEL.into(),
        })
        .is_err()
    );
}

#[tokio::test]
async fn together_chat_preserves_the_reference_controls_and_effort_mapping() {
    let mut provider = sse_provider(chat_fixture(false)).await;
    let protocol = RigProtocol::for_provider("openai_compatible", Some("together")).unwrap();
    let driver = driver(&provider, protocol, MODEL);
    for (flat, nested, expected) in [
        (None, None, None),
        (Some(Value::Null), Some(json!("high")), None),
        (Some(json!("none")), None, Some("none")),
        (Some(json!("minimal")), None, Some("low")),
        (Some(json!("low")), None, Some("low")),
        (Some(json!("medium")), None, Some("medium")),
        (Some(json!("high")), None, Some("high")),
        (Some(json!("xhigh")), None, Some("max")),
        (Some(json!("max")), None, Some("max")),
        (None, Some(json!("xhigh")), Some("max")),
    ] {
        let mut input = request();
        input.parameters.temperature = Some(3.0);
        input.parameters.top_p = Some(0.7);
        input.parameters.additional.extend([
            ("user".into(), json!("synthetic-private-caller")),
            ("seed".into(), json!(17)),
            ("logit_bias".into(), json!({"1":2})),
            ("logprobs".into(), json!(true)),
            ("top_logprobs".into(), json!(1)),
            ("stream_options".into(), json!({"include_usage":true})),
            ("stop".into(), json!(["synthetic end"])),
            ("presence_penalty".into(), json!(0.2)),
            ("frequency_penalty".into(), json!(-0.1)),
            ("parallel_tool_calls".into(), json!(true)),
        ]);
        if let Some(flat) = flat {
            input
                .parameters
                .additional
                .insert("reasoning_effort".into(), flat);
        }
        if let Some(nested) = nested {
            input.parameters.additional.insert(
                "reasoning".into(),
                json!({"effort":nested,"summary":"auto"}),
            );
        }
        driver.validate_request(&input).unwrap();
        let events = driver.stream(input).collect::<Vec<_>>().await;
        let Some((Ok(DriverEvent::Completed(result)), messages)) = events.split_last() else {
            panic!("missing Together completion");
        };
        assert!(messages.iter().any(|event| matches!(event, Ok(DriverEvent::Message(message)) if message.content == "Réponse.")));
        assert_eq!(result.text, "Réponse.");
        assert_eq!(result.finish_reason.as_deref(), Some("stop"));
        assert_eq!(
            (result.usage.input_tokens, result.usage.output_tokens),
            (12, 4)
        );
        assert_eq!(result.usage.token_quality, UsageQuality::Exact);
        let sent = provider.requests.try_recv().unwrap();
        assert_eq!(sent.path, "/v1/chat/completions");
        assert_eq!(sent.headers["authorization"], "Bearer synthetic-key");
        assert_eq!(sent.body["model"], MODEL);
        assert_eq!(sent.body["messages"].as_array().unwrap().len(), 4);
        assert_eq!(
            sent.body["messages"][3]["content"],
            "Réponds au tour actuel"
        );
        for (field, value) in [
            ("max_tokens", json!(64)),
            ("temperature", json!(3.0)),
            ("top_p", json!(0.7)),
            ("seed", json!(17)),
            ("logit_bias", json!({"1":2})),
            ("logprobs", json!(true)),
            ("top_logprobs", json!(1)),
            ("stream_options", json!({"include_usage":true})),
            ("stop", json!(["synthetic end"])),
            ("presence_penalty", json!(0.2)),
            ("frequency_penalty", json!(-0.1)),
        ] {
            assert_eq!(sent.body[field], value, "Together control {field}");
        }
        assert_eq!(
            sent.body.get("reasoning_effort").and_then(Value::as_str),
            expected
        );
        for field in [
            "user",
            "parallel_tool_calls",
            "reasoning",
            "max_completion_tokens",
        ] {
            assert!(sent.body.get(field).is_none(), "unexpected {field}");
        }
        assert!(provider.requests.try_recv().is_err());
    }

    for invalid in [json!("default"), json!({"invalid":true})] {
        let mut input = request();
        input
            .parameters
            .additional
            .insert("reasoning_effort".into(), invalid);
        assert!(matches!(
            driver.validate_request(&input),
            Err(InferenceError::InvalidRequest(_))
        ));
        assert!(provider.requests.try_recv().is_err());
    }
}

#[tokio::test]
async fn together_chat_retains_parallel_control_for_a_real_result_tool() {
    let mut provider = sse_provider(structured_tool_stream(r#"{"decision": true}"#)).await;
    let protocol = RigProtocol::for_provider("openai_compatible", Some("together")).unwrap();
    let driver = driver(&provider, protocol, MODEL);
    let mut input = request();
    input.output = Output::ToolJson {
        name: "final_result".into(),
        schema: json!({"type":"object","properties":{"decision":{"type":"boolean"}},
            "required":["decision"],"additionalProperties":false}),
    };
    input.parameters.additional.extend([
        ("parallel_tool_calls".into(), json!(false)),
        ("reasoning_effort".into(), json!("low")),
    ]);
    let events = driver.stream(input).collect::<Vec<_>>().await;
    let Some(Ok(DriverEvent::Completed(result))) = events.last() else {
        panic!("missing Together tool result");
    };
    assert_eq!(result.structured_output, Some(json!({"decision":true})));
    let sent = provider.requests.try_recv().unwrap();
    assert_eq!(sent.body["tools"][0]["function"]["name"], "final_result");
    assert_eq!(sent.body["reasoning_effort"], "low");
    assert_eq!(sent.body["parallel_tool_calls"], false);
    assert!(provider.requests.try_recv().is_err());
}
