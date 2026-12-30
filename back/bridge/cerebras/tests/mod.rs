use rig_core::{
    completion::{CompletionRequest, Effort, Reasoning, ToolDefinition},
    message::ToolName,
    operation::Completion,
    providers::openai::wire::OpenAIConfig,
    wire::{Body, Mode, Operation, Wire},
};
use serde_json::{Value, json};

use super::{CHAT_DIALECT, PROVIDER_PROFILE, adapt_chat_request};

#[test]
fn chat_wire_preserves_functional_fields_and_adapts_effort_to_the_model() {
    let efforts = [
        None,
        Some(Reasoning::Off),
        Some(Effort::Minimal.into()),
        Some(Effort::Low.into()),
        Some(Effort::Medium.into()),
        Some(Effort::High.into()),
        Some(Effort::XHigh.into()),
        Some(Effort::Max.into()),
    ];
    // The pinned Python Cerebras policy yields the same table for Chat.
    let always = [
        None,
        Some("low"),
        Some("low"),
        Some("low"),
        Some("medium"),
        Some("high"),
        Some("high"),
        Some("high"),
    ];
    let optional = [None, Some("none"), None, None, None, None, None, None];
    let cases = [
        ("gpt-oss-120b", always),
        ("GPT-OSS-future-synthetic", always),
        ("zai-glm-4.7", optional),
        ("ZAI-synthetic", optional),
        ("llama-3.3-70b", [None; 8]),
        ("unmapped-synthetic", [None; 8]),
    ];
    for (model, expected) in cases {
        let wire = OpenAIConfig::with_key(&CHAT_DIALECT, "synthetic-key")
            .with_base_url(PROVIDER_PROFILE.base_url)
            .chat(model);
        for (requested, expected) in efforts.into_iter().zip(expected) {
            let mut request = CompletionRequest::new("Synthetic forecast")
                .max_tokens(127)
                .temperature(0.7)
                .top_p(0.9)
                .seed(51)
                .tool(ToolDefinition::new(
                    ToolName::new("report").unwrap(),
                    "Return synthetic result",
                    json!({"type":"object"}),
                ))
                .additional_params(json!({"user":"synthetic-user", "logit_bias":{"1":4}}));
            request.options.reasoning = requested;
            adapt_chat_request(Some(model), &mut request);
            let request = Completion::prepare(request, &wire.describe()).unwrap();
            let encoded = wire.encode(request, Mode::Streaming).unwrap().request;
            assert_eq!(encoded.uri().path(), "/v1/chat/completions");
            assert_eq!(encoded.headers()["authorization"], "Bearer synthetic-key");
            let Body::Bytes(bytes) = encoded.body() else {
                panic!("expected a JSON chat body");
            };
            let body: Value = serde_json::from_slice(bytes).unwrap();
            assert_eq!(body["model"], model);
            assert_eq!(
                body["messages"],
                json!([{"role":"user","content":"Synthetic forecast"}])
            );
            assert_eq!(body["tools"][0]["function"]["name"], "report");
            assert_eq!(body["max_tokens"], 127);
            assert!(body.get("max_completion_tokens").is_none());
            assert_eq!(body["temperature"], 0.7);
            assert_eq!(body["top_p"], 0.9);
            assert_eq!(body["seed"], 51);
            assert_eq!(body["stream"], true);
            assert!(body.get("user").is_none());
            assert!(body.get("logit_bias").is_none());
            assert!(body.get("reasoning").is_none());
            assert_eq!(
                body.get("reasoning_effort").and_then(Value::as_str),
                expected,
                "{model} {requested:?}"
            );
        }
    }
}
