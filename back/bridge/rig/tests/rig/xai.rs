use crate::app::inference::rig::{ModelDriver, PhysicalCall, Compact};
use super::*;

const CHAT: RigProtocol = RigProtocol::Compatible {
    dialect: &rig_core::providers::xai::DIALECT,
    responses: false,
};

fn protocol() -> RigProtocol {
    RigProtocol::for_provider("openai_compatible", Some("xai")).unwrap()
}

#[tokio::test]
async fn xai_uses_matching_model_effort_grades_and_preserves_sampling() {
    let profile = crate::app::llm::provider_catalog::by_endpoint("https://api.x.ai/v1").unwrap();
    assert_eq!(profile.code, "xai");
    assert_eq!(profile.auth_type, "api_key");
    assert_eq!(profile.models_dev_id, Some("xai"));
    assert_eq!(profile.capabilities, ["chat"]);
    let mut provider = mock_provider(StatusCode::BAD_REQUEST, HeaderMap::new(), "{}".into()).await;
    for (wire, responses) in [(CHAT, false), (protocol(), true)] {
        for (model, requested, expected, thinking) in [
            ("grok-3", Some("none"), Some("none"), false),
            ("grok-3-mini", Some("medium"), Some("high"), true),
            ("grok-3-mini-fast", Some("none"), Some("none"), false),
            ("grok-3-mini-latest", Some("none"), Some("low"), true),
            ("grok-3-mini-latest", None, None, true),
            ("grok-4-0709", Some("minimal"), Some("low"), true),
            (
                "grok-4-fast-reasoning",
                Some("medium"),
                Some("medium"),
                true,
            ),
            (
                "grok-4-1-fast-non-reasoning",
                Some("xhigh"),
                Some("high"),
                true,
            ),
            ("grok-4.3", Some("max"), Some("high"), true),
            ("grok-4.3-latest", None, None, false),
            ("grok-4.5", Some("none"), Some("low"), true),
            ("grok-4.5", Some("xhigh"), Some("high"), true),
            ("grok-4.6", None, None, true),
            ("grok-4.6", Some("xhigh"), Some("xhigh"), true),
            ("grok-4.7", Some("high"), Some("high"), true),
            ("grok-4.7", Some("max"), Some("xhigh"), true),
            ("grok-build-latest", Some("medium"), Some("medium"), true),
            ("grok-4-6", Some("high"), None, false),
            ("grok-4", Some("invalid"), None, false),
            ("unknown", Some("invalid"), None, false),
        ] {
            let client = driver(&provider, wire, model);
            let mut input = request();
            input.parameters.temperature = Some(0.3);
            input.parameters.top_p = Some(0.7);
            input.parameters.additional = json!({
                "reasoning":{"summary":"auto", "context":"not-forwarded"},
                "user":"synthetic-user", "stop":"end", "top_logprobs":3,
                "presence_penalty":0.2,"frequency_penalty":0.3,
                "seed":17, "stream_options":{"include_usage":true},
                "logit_bias":{"3":2}, "logprobs":true, "parallel_tool_calls":true,
                "metadata":{"fixture":1},"truncation":"auto","store":true,
            })
            .as_object()
            .unwrap()
            .clone();
            if let Some(value) = requested {
                input
                    .parameters
                    .additional
                    .insert("reasoning_effort".into(), json!(value));
            }
            let instructions = input.system_prompt.clone();
            client.validate_request(&input).unwrap();
            let call = client.physical_call();
            assert!(matches!(
                call.stream(input).next().await,
                Some(Err(InferenceError::Provider(_)))
            ));
            assert_eq!(call.chat_fallback_status(), None);
            let sent = provider.requests.try_recv().unwrap();
            assert_eq!(sent.headers["authorization"], "Bearer synthetic-key");
            let body = sent.body;
            assert_eq!(body["model"], model);
            assert_eq!(body["temperature"], 0.3);
            assert_eq!(body["top_p"], 0.7);
            assert_eq!(body["user"], "synthetic-user");
            assert_eq!(body["top_logprobs"], 3);
            for field in ["presence_penalty", "frequency_penalty", "stop"] {
                assert_eq!(
                    body.get(field).is_some(),
                    !thinking && !responses,
                    "{model} {field}"
                );
            }
            assert!(body.get("parallel_tool_calls").is_none());
            if responses {
                assert_eq!(sent.path, "/v1/responses");
                assert_eq!(body["max_output_tokens"], 64);
                assert_eq!(body["store"], false);
                assert_eq!(body["metadata"], json!({"fixture":1}));
                assert_eq!(body["truncation"], "auto");
                assert_eq!(body["instructions"], instructions);
                let mut reasoning = json!({"summary":"auto"});
                if let Some(effort) = expected {
                    reasoning["effort"] = json!(effort);
                }
                let supported = !matches!(model, "grok-4-6" | "grok-4" | "unknown");
                assert_eq!(
                    body.get("reasoning"),
                    supported.then_some(&reasoning),
                    "{model}"
                );
                for field in [
                    "reasoning_effort",
                    "seed",
                    "logit_bias",
                    "logprobs",
                    "stream_options",
                ] {
                    assert!(body.get(field).is_none(), "{field}");
                }
            } else {
                assert_eq!(sent.path, "/v1/chat/completions");
                assert_eq!(body["max_tokens"], 64);
                assert_eq!(
                    body.get("reasoning_effort"),
                    expected.map(|e| json!(e)).as_ref(),
                    "{model}"
                );
                assert_eq!(body["stream_options"]["include_usage"], true);
                assert_eq!(body["seed"], 17);
                assert_eq!(body["logit_bias"], json!({"3":2}));
                assert_eq!(body["logprobs"], true);
                for field in ["reasoning", "store", "metadata", "truncation"] {
                    assert!(body.get(field).is_none(), "{field}");
                }
            }
        }
        let mut input = request();
        input
            .parameters
            .additional
            .insert("reasoning".into(), json!({"effort":"bad"}));
        assert!(matches!(
            driver(&provider, wire, "grok-4.3").validate_request(&input),
            Err(InferenceError::InvalidRequest(_))
        ));
        assert!(provider.requests.try_recv().is_err());
    }
}

#[tokio::test]
async fn xai_replays_the_encrypted_reasoning_with_its_tool_call() {
    perplexity_policy::retry_tool(protocol(), "grok-4.3", true).await;
}

#[tokio::test]
async fn xai_compact_inlines_instructions_and_keeps_opaque_history_at_the_saved_endpoint() {
    let item = json!({"type":"compaction","encrypted_content":"synthetic-opaque"});
    let document = json!({"id":"cmp_synthetic","object":"response.compaction","output":[item],
        "usage":{"input_tokens":42,"output_tokens":9,"total_tokens":51}});
    let mut provider = mock_provider(StatusCode::OK, HeaderMap::new(), document.to_string()).await;
    provider.base_url = provider.base_url.replace("/v1", "/custom/v2/");
    let client = driver(&provider, protocol(), "grok-4.3");
    let user = json!({"role":"user","content":"query"});
    let system = json!({"role":"system","content":"test"});
    for (body, expected) in [
        (
            json!({"input":"query","instructions":"test"}),
            json!([system, user]),
        ),
        (
            json!({"input":[item,user],"instructions":"test"}),
            json!([system, item, user]),
        ),
        (json!({"input":[user],"instructions":""}), json!([user])),
    ] {
        let (output, usage) = client
            .compact_call(Uuid::new_v4(), Uuid::new_v4(), &body)
            .await
            .unwrap();
        assert_eq!(output, document);
        assert_eq!(usage.input_tokens, 42);
        assert_eq!(usage.output_tokens, 9);
        let sent = provider.requests.try_recv().unwrap();
        assert_eq!(sent.headers["authorization"], "Bearer synthetic-key");
        assert_eq!(sent.path, "/custom/v2/responses/compact");
        assert_eq!(sent.body, json!({"model":"grok-4.3","input":expected}));
    }
    assert!(provider.requests.try_recv().is_err());
}
