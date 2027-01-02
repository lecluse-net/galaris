use crate::app::inference::rig::{ModelDriver, PhysicalCall};
use super::*;

const MODEL: &str = "nvidia/fixture";

fn chat_protocol() -> RigProtocol {
    let RigProtocol::Compatible { dialect, responses: true } = protocol() else {
        panic!("expected the registered NVIDIA Responses protocol");
    };
    RigProtocol::Compatible { dialect, responses: false }
}

fn protocol() -> RigProtocol {
    RigProtocol::for_provider("openai_compatible", Some("nvidia")).unwrap()
}

#[tokio::test]
async fn nvidia_chat_tools_and_responses_replay_keep_only_portable_call_ids() {
    let provider = mock_provider(StatusCode::BAD_REQUEST, HeaderMap::new(), "{}".into()).await;
    let chat = driver(&provider, chat_protocol(), MODEL);
    perplexity_policy::chat_tools(provider, chat, true).await;
    perplexity_policy::portable_tool(protocol(), MODEL).await;
}

#[tokio::test]
async fn nvidia_wire_matches_chat_and_responses_controls_without_fallback() {
    let profile =
        crate::app::llm::provider_catalog::by_endpoint("https://integrate.api.nvidia.com/v1/")
            .unwrap();
    assert_eq!(profile.code, "nvidia");
    assert_eq!(profile.auth_type, "api_key");
    assert_eq!(profile.models_dev_id, Some("nvidia"));
    assert_eq!(profile.provider_type, "openai_compatible");
    assert_eq!(profile.capabilities, ["chat"]);
    for (protocol, responses) in [(protocol(), true), (chat_protocol(), false)] {
        let mut provider =
            mock_provider(StatusCode::BAD_REQUEST, HeaderMap::new(), "{}".into()).await;
        let driver = driver(&provider, protocol, MODEL);
        assert!(driver.alternate_chat().is_none());
        for (flat, nested, expected) in [
            (None, None, None),
            (Some(Value::Null), Some("high"), responses.then_some("high")),
            (None, Some("minimal"), Some("low")),
            (Some(json!("none")), Some("high"), Some("none")),
            (Some(json!("low")), None, Some("low")),
            (Some(json!("medium")), None, Some("medium")),
            (Some(json!("high")), None, Some("high")),
            (Some(json!("xhigh")), None, Some("xhigh")),
            (Some(json!("max")), None, Some("max")),
        ] {
            let mut input = request();
            input.parameters.temperature = Some(2.5);
            input.parameters.top_p = Some(0.6);
            let fields = &mut input.parameters.additional;
            fields.extend([
                ("reasoning".into(), json!({"summary":"auto"})),
                ("top_logprobs".into(), json!(2)),
                ("truncation".into(), json!("auto")),
                ("parallel_tool_calls".into(), json!(true)),
                ("user".into(), json!("private")),
                ("store".into(), json!(true)),
                ("metadata".into(), json!({"tag":"private"})),
                ("thinking".into(), json!({"type":"disabled"})),
            ]);
            if let Some(value) = nested {
                fields.insert(
                    "reasoning".into(),
                    json!({"effort":value, "summary":"auto"}),
                );
            }
            if let Some(value) = flat {
                fields.insert("reasoning_effort".into(), value);
            }
            let chat_fields = [
                ("logprobs", json!(true)),
                ("seed", json!(19)),
                ("presence_penalty", json!(0.1)),
                ("frequency_penalty", json!(-0.2)),
                ("logit_bias", json!({"1":5})),
                ("stop", json!(["END"])),
                ("stream_options", json!({"include_usage":true})),
            ];
            for (field, value) in &chat_fields {
                fields.insert((*field).into(), value.clone());
            }
            let system = input.system_prompt.clone();
            driver.validate_request(&input).unwrap();
            let call = driver.physical_call();
            assert!(matches!(
                call.stream(input).next().await,
                Some(Err(InferenceError::Provider(_)))
            ));
            assert_eq!(call.chat_fallback_status(), None);
            let sent = provider.requests.try_recv().unwrap();
            assert_eq!(sent.headers["authorization"], "Bearer synthetic-key");
            let body = sent.body;
            assert_eq!(body["model"], MODEL);
            assert_eq!(body["temperature"], 2.5);
            assert_eq!(body["top_p"], 0.6);
            assert_eq!(body["top_logprobs"], 2);
            for field in [
                "user",
                "store",
                "metadata",
                "thinking",
                "parallel_tool_calls",
            ] {
                assert!(body.get(field).is_none(), "unexpected {field}");
            }
            for (field, value) in chat_fields {
                assert_eq!(body.get(field), (!responses).then_some(&value), "{field}");
            }
            if responses {
                assert_eq!(sent.path, "/v1/responses");
                assert_eq!(body["max_output_tokens"], 64);
                assert_eq!(body["truncation"], "auto");
                assert_eq!(body["input"][0]["role"], "system");
                assert_eq!(body["input"][0]["content"][0]["text"], system);
                assert!(body.get("instructions").is_none());
                assert!(body.get("reasoning_effort").is_none());
                assert_eq!(
                    body.get("reasoning"),
                    expected.map(|effort| json!({"effort":effort})).as_ref()
                );
            } else {
                assert_eq!(sent.path, "/v1/chat/completions");
                assert_eq!(body["max_tokens"], 64);
                assert!(body.get("truncation").is_none());
                assert!(body.get("reasoning").is_none());
                assert_eq!(
                    body.get("reasoning_effort"),
                    expected.map(|effort| json!(effort)).as_ref()
                );
            }
            assert!(provider.requests.try_recv().is_err());
        }
        let mut input = request();
        input
            .parameters
            .additional
            .insert("reasoning".into(), json!({"effort":"invalid"}));
        assert!(matches!(
            driver.validate_request(&input),
            Err(InferenceError::InvalidRequest(_))
        ));
        assert!(provider.requests.try_recv().is_err());
    }
}

#[tokio::test]
async fn nvidia_and_deepseek_native_responses_do_not_reintroduce_store() {
    for (profile, model) in [("nvidia", MODEL), ("deepseek", "deepseek-v4-pro")] {
        let protocol = RigProtocol::for_provider("openai_compatible", Some(profile)).unwrap();
        let mut provider =
            mock_provider(StatusCode::BAD_REQUEST, HeaderMap::new(), "{}".into()).await;
        let driver = driver(&provider, protocol, model);
        for stream in [false, true] {
            let call = driver.physical_responses_for(Uuid::new_v4(), stream);
            assert!(matches!(
                call.stream(request()).next().await,
                Some(Err(InferenceError::Provider(_)))
            ));
            let body = provider.requests.try_recv().unwrap().body;
            assert_eq!(body["model"], model);
            assert!(body.get("store").is_none(), "{profile} {stream}");
            assert!(provider.requests.try_recv().is_err());
        }
    }
}
