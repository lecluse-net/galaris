use crate::app::inference::rig::ProviderProtocol as _;
use crate::app::inference::rig::{ModelDriver, PhysicalCall};
use axum::{
    Json, Router,
    extract::{OriginalUri, State},
    http::{HeaderMap, StatusCode},
    response::IntoResponse,
    routing::post,
};
use serde_json::json;
use tokio::{net::TcpListener, sync::mpsc, task::JoinHandle};
use uuid::Uuid;

mod cohere_chat;
mod deepseek;
mod fireworks_chat;
mod image;
mod mistral_chat;
mod nvidia;
mod partial_failure;
mod perplexity_policy;
mod together_chat;
mod xai;

use super::*;
use crate::app::{
    inference::contracts::{InferenceOrigin, ModelParameters, PromptMessage},
    inference::facade::{PhysicalAgentEvent, ValidationRetry},
    inference::structured_output::{StructuredMode, StructuredOutputSpec},
    inference::store::ProfileFallbackReason,
};

struct Received {
    path: String,
    headers: HeaderMap,
    body: Value,
}

struct Provider {
    base_url: String,
    requests: mpsc::UnboundedReceiver<Received>,
    server: JoinHandle<()>,
}

impl Drop for Provider {
    fn drop(&mut self) {
        self.server.abort();
    }
}

async fn mock_provider(status: StatusCode, headers: HeaderMap, sse: String) -> Provider {
    mock_provider_with_chat((status, headers, sse), None).await
}

type MockResponse = (StatusCode, HeaderMap, String);

async fn mock_provider_with_chat(response: MockResponse, chat: Option<MockResponse>) -> Provider {
    type TestState = (
        mpsc::UnboundedSender<Received>,
        MockResponse,
        Option<MockResponse>,
    );

    async fn receive(
        State((sender, response, chat)): State<TestState>,
        OriginalUri(uri): OriginalUri,
        headers: HeaderMap,
        Json(body): Json<Value>,
    ) -> impl IntoResponse {
        let _ = sender.send(Received {
            path: uri.path().to_owned(),
            headers,
            body,
        });
        if uri.path() == "/v1/chat/completions" {
            chat.unwrap_or(response)
        } else {
            response
        }
    }

    let (sender, requests) = mpsc::unbounded_channel();
    let state: TestState = (sender, response, chat);
    let router = Router::new()
        .route("/{*path}", post(receive))
        .with_state(state);
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base_url = format!("http://{}/v1", listener.local_addr().unwrap());
    let server = tokio::spawn(async move {
        axum::serve(listener, router).await.unwrap();
    });
    Provider {
        base_url,
        requests,
        server,
    }
}

async fn sse_provider(sse: String) -> Provider {
    mock_provider(StatusCode::OK, event_stream_headers(), sse).await
}

fn event_stream_headers() -> HeaderMap {
    let mut headers = HeaderMap::new();
    headers.insert("content-type", "text/event-stream".parse().unwrap());
    headers
}

fn request() -> InferenceRequest {
    InferenceRequest {
        run_id: Uuid::new_v4(),
        llm_id: 1,
        origin: InferenceOrigin::Conversation {
            round_id: Uuid::new_v4(),
        },
        prompt: "Réponds au tour actuel".into(),
        system_prompt: "Instruction synthétique".into(),
        history: vec![
            PromptMessage {
                role: PromptRole::User,
                content: "Bonjour".into(),
            },
            PromptMessage {
                role: PromptRole::Assistant,
                content: "Salut".into(),
            },
        ],
        parameters: ModelParameters {
            max_output_tokens: Some(64),
            ..ModelParameters::default()
        },
        output: Output::Text,
        purpose: "synthetic_rig_parity".into(),
        deadline_seconds: None,
    }
}

fn driver(provider: &Provider, protocol: RigProtocol, model: &str) -> RigDriver {
    RigDriver::new(RigProviderSettings {
        protocol,
        base_url: provider.base_url.clone(),
        api_key: "synthetic-key".into(),
        model: model.into(),
    })
    .unwrap()
}

fn event_stream(frames: Vec<Value>) -> String {
    frames
        .into_iter()
        .map(|event| {
            format!(
                "event: {}\ndata: {event}\n\n",
                event["type"].as_str().unwrap()
            )
        })
        .collect()
}

fn structured_tool_stream(arguments: &str) -> String {
    let chunk = |delta, finish_reason| {
        json!({
            "id": "chatcmpl_synthetic",
            "object": "chat.completion.chunk",
            "created": 1,
            "model": "gpt-4.1-mini",
            "choices": [{"index":0,"delta":delta,"finish_reason":finish_reason}]
        })
    };
    let first = chunk(
        json!({"role":"assistant","content":"Private candidate preview", "tool_calls":[
            {"index":0,"id":"call_synthetic_retry","type":"function",
             "function":{"name":"final_result","arguments":arguments}},
        ]}),
        Value::Null,
    );
    let end = chunk(json!({}), json!("tool_calls"));
    format!("data: {first}\n\ndata: {end}\n\ndata: [DONE]\n\n")
}

#[tokio::test]
async fn structured_retry_replays_the_same_tool_call_and_keeps_raw_frames_private() {
    let mut invalid_provider = sse_provider(structured_tool_stream(r#"{"decision":"true"}"#)).await;
    let initial_driver = driver(&invalid_provider, RigProtocol::OpenAiChat, "gpt-4.1-mini");
    let mut input = request();
    input.output = Output::Registered {
        spec: StructuredOutputSpec::specification(
            "galaris.process.binary-answer/v1",
            StructuredMode::Tool,
            serde_json::Map::new(),
        )
        .unwrap(),
    };
    let events = InferenceFacade::physical_stream(
        &initial_driver,
        input.clone(),
        tokio_util::sync::CancellationToken::new(),
    )
    .collect::<Vec<_>>()
    .await;
    let [
        PhysicalAgentEvent::Result {
            result,
            retry: Some(retry),
        },
    ] = events.as_slice()
    else {
        panic!("Expected a private correction and no candidate messages.");
    };
    assert!(!result.success);
    assert!(result.structured_output.is_none());
    assert!(result.messages.is_empty());
    let encoded = serde_json::to_value(retry).unwrap();
    serde_json::from_value::<ValidationRetry>(encoded)
        .unwrap()
        .apply_to(&mut input);
    let initial = invalid_provider.requests.try_recv().unwrap();
    assert_eq!(
        initial.body["messages"].as_array().unwrap().last().unwrap()["content"],
        input.prompt
    );

    let mut valid_provider = sse_provider(structured_tool_stream(r#"{"decision":true}"#)).await;
    let corrected_driver = driver(&valid_provider, RigProtocol::OpenAiChat, "gpt-4.1-mini");
    let result = InferenceFacade::run(&corrected_driver, input.clone()).await;
    assert!(result.success);
    assert_eq!(result.structured_output, Some(json!({"decision":true})));
    assert_eq!(result.prompt, input.prompt);
    let corrected = valid_provider.requests.try_recv().unwrap();
    let messages = corrected.body["messages"].as_array().unwrap();
    let [original, assistant, feedback] = &messages[messages.len() - 3..] else {
        panic!("Expected the original prompt, invalid tool call and correction.");
    };
    assert_eq!(original["content"], input.prompt);
    let replayed = &assistant["tool_calls"][0];
    assert_eq!(replayed["id"], "call_synthetic_retry");
    assert_eq!(replayed["function"]["name"], "final_result");
    assert_eq!(
        serde_json::from_str::<Value>(replayed["function"]["arguments"].as_str().unwrap()).unwrap(),
        json!({"decision":"true"}),
    );
    assert_eq!(feedback["role"], "tool");
    assert_eq!(feedback["tool_call_id"], "call_synthetic_retry");
    assert!(feedback["content"].as_str().unwrap().contains("/decision"));
}

#[tokio::test]
async fn native_anthropic_maps_history_blocks_and_cache_accounting() {
    let fixture = event_stream(vec![
        json!({"type":"message_start", "message":{
            "id":"msg_synthetic", "type":"message", "role":"assistant", "model":"claude-sonnet-4-6",
            "content":[], "stop_reason":null, "stop_sequence":null, "usage":{
                "input_tokens":9, "cache_read_input_tokens":4, "cache_creation_input_tokens":2,
                "output_tokens":0
        }}}),
        json!({"type":"content_block_start","index":0,"content_block":{"type":"thinking","thinking":"","signature":""}}),
        json!({"type":"content_block_delta","index":0,"delta":{"type":"thinking_delta","thinking":"Un raisonnement."}}),
        json!({"type":"content_block_stop","index":0}),
        json!({"type":"content_block_start","index":1,"content_block":{"type":"text","text":""}}),
        json!({"type":"content_block_delta","index":1,"delta":{"type":"text_delta","text":"Réponse"}}),
        json!({"type":"content_block_delta","index":1,"delta":{"type":"text_delta","text":" test."}}),
        json!({"type":"content_block_stop","index":1}),
        json!({"type":"message_delta","delta":{"stop_reason":"end_turn","stop_sequence":null},"usage":{"output_tokens":6}}),
        json!({"type":"message_stop"}),
    ]);
    let mut provider = sse_provider(fixture).await;
    let events = driver(&provider, RigProtocol::Anthropic, "claude-sonnet-4-6")
        .stream(request())
        .map(Result::unwrap)
        .collect::<Vec<_>>()
        .await;
    let sent = provider.requests.try_recv().unwrap();
    assert_eq!(sent.path, "/v1/messages");
    assert_eq!(sent.headers["x-api-key"], "synthetic-key");
    assert_eq!(sent.headers["anthropic-version"], "2023-06-01");
    assert_eq!(sent.body["model"], "claude-sonnet-4-6");
    assert_eq!(sent.body["max_tokens"], 64);
    assert_eq!(sent.body["stream"], true);
    assert!(
        sent.body["system"]
            .to_string()
            .contains("Instruction synthétique")
    );
    let history = sent.body["messages"].as_array().unwrap();
    assert_eq!(history.len(), 3);
    assert_eq!(history[1]["role"], "assistant");
    assert!(
        history[2]["content"]
            .to_string()
            .contains("Réponds au tour actuel")
    );
    assert!(events.iter().any(|event| matches!(event, DriverEvent::Message(message)
        if message.tool_name.as_deref() == Some("thinking") && message.content == "Un raisonnement.")));
    let Some(DriverEvent::Completed(result)) = events.last() else {
        panic!("missing Anthropic result")
    };
    assert_eq!(result.text, "Réponse test.");
    assert_eq!(result.usage.input_tokens, 15);
    assert_eq!(result.usage.cache_read_tokens, 4);
    assert_eq!(result.usage.cache_write_tokens, 2);
    assert_eq!(result.usage.output_tokens, 6);
    assert_eq!(result.finish_reason.as_deref(), Some("stop"));
    assert!(provider.requests.try_recv().is_err());
}

#[tokio::test]
async fn native_anthropic_keeps_a_paused_turn_terminal_reason() {
    let fixture = event_stream(vec![
        json!({"type": "message_start", "message": {"id": "msg_synthetic", "type": "message",
            "role": "assistant", "model": "claude-sonnet-4-6", "content": [],
            "usage": {"input_tokens": 9}}}),
        json!({"type": "content_block_start", "index": 0, "content_block": {"type": "text",
            "text": "Résultat partiel"}}),
        json!({"type": "content_block_stop", "index": 0}),
        json!({"type": "message_delta", "delta": {"stop_reason": "pause_turn"},
            "usage": {"output_tokens": 3}}),
        json!({"type": "message_stop"}),
    ]);
    let provider = sse_provider(fixture).await;
    let events = driver(&provider, RigProtocol::Anthropic, "claude-sonnet-4-6")
        .stream(request())
        .map(Result::unwrap)
        .collect::<Vec<_>>()
        .await;
    let Some(DriverEvent::Completed(result)) = events.last() else {
        panic!("missing Anthropic result")
    };
    assert_eq!(result.finish_reason.as_deref(), Some("pause_turn"));
    assert_eq!(result.usage.output_tokens, 3);
}

fn chat_fixture(truncated: bool) -> String {
    let text = json!({
        "id":"chatcmpl_synthetic", "object":"chat.completion.chunk", "created":1,
        "model":"gpt-4.1-mini", "choices":[{"index":0,
            "delta":{"role":"assistant","content":"Réponse."},"finish_reason":null
        }]
    });
    let end = json!({
        "id":"chatcmpl_synthetic", "object":"chat.completion.chunk", "created":1,
        "model":"gpt-4.1-mini", "choices":[{"index":0,"delta":{},"finish_reason":"stop"}],
        "usage": {"prompt_tokens":12,"completion_tokens":4,"total_tokens":16}
    });
    if truncated {
        format!("data: {text}\n\n")
    } else {
        format!("data: {text}\n\ndata: {end}\n\ndata: [DONE]\n\n")
    }
}

#[tokio::test]
async fn context_warning_uses_the_selected_window_and_the_final_tool_catalogue() {
    let mut provider = sse_provider(chat_fixture(false)).await;
    let protocol = RigProtocol::OpenAiChat;
    assert!(driver(&provider, protocol, "unlisted-fixture").context_window().is_none());
    let known = driver(&provider, protocol, "gpt-4.1-mini");
    assert!(known.model.spec().and_then(|spec| spec.context_window).is_some());
    assert!(known.context_window().is_none());
    let model = known.with_context_length(Some(128));
    let mut turn = ToolTurn::default();
    let description = "Synthetic lookup. ".repeat(100);
    turn.definitions.push(("lookup".into(), description.clone(), json!({
        "type":"object","properties":{},"additionalProperties":false
    })));
    let plain = model.physical_call();
    let _unsent = plain.stream(request());
    assert!(plain.context_warning().is_none());
    let tool = model.physical_call().with_tools(turn);
    let stream = tool.stream(request());
    let warning = tool.context_warning().unwrap();
    assert_eq!(warning.context_length, 128);
    assert!(warning.estimated_input_tokens > 128);
    assert!(provider.requests.try_recv().is_err());
    let events = stream.collect::<Vec<_>>().await;
    assert!(matches!(events.last(), Some(Ok(DriverEvent::Completed(_)))));
    let sent = provider.requests.try_recv().unwrap();
    assert_eq!(sent.body["tools"][0]["function"]["description"], description);
    assert!(provider.requests.try_recv().is_err());
}

#[tokio::test]
async fn custom_chat_forwards_profile_effort_for_an_unlisted_model() {
    let mut provider = sse_provider(chat_fixture(false)).await;
    let protocol = RigProtocol::for_provider("openai_compatible", None).unwrap();
    let driver = driver(&provider, protocol, "private-model");
    let mut input = request();
    input.parameters.temperature = Some(0.0);
    for (effort, expected) in [("high", "high"), ("minimal", "low"), ("none", "none")] {
        input.parameters.additional.insert("reasoning_effort".into(), json!(effort));
        driver.validate_request(&input).unwrap();
        let events = driver.stream(input.clone()).collect::<Vec<_>>().await;
        assert!(matches!(events.last(), Some(Ok(DriverEvent::Completed(_)))));
        let sent = provider.requests.try_recv().unwrap();
        assert_eq!(sent.body["model"], "private-model");
        assert_eq!(sent.body["reasoning_effort"], expected);
        assert_eq!(sent.body["temperature"], 0.0);
        assert!(sent.body.get("reasoning").is_none());
    }
    input.parameters.additional.insert("reasoning_effort".into(), json!("invalid"));
    assert!(driver.validate_request(&input).is_err());
    assert!(provider.requests.try_recv().is_err());
}

#[tokio::test]
async fn chat_keeps_terminal_usage_and_refuses_a_truncated_stream() {
    for truncated in [false, true] {
        let mut provider = sse_provider(chat_fixture(truncated)).await;
        let events = driver(&provider, RigProtocol::OpenAiChat, "gpt-4.1-mini")
            .stream(request())
            .collect::<Vec<_>>()
            .await;
        let sent = provider.requests.try_recv().unwrap();
        assert_eq!(sent.path, "/v1/chat/completions");
        assert_eq!(sent.headers["authorization"], "Bearer synthetic-key");
        assert_eq!(sent.body["messages"][0]["role"], "system");
        assert_eq!(sent.body["messages"][1]["content"], "Bonjour");
        assert_eq!(
            sent.body["messages"][3]["content"],
            "Réponds au tour actuel"
        );
        assert_eq!(sent.body["stream"], true);
        assert!(
            events
                .iter()
                .any(|event| matches!(event, Ok(DriverEvent::Message(message))
            if message.content == "Réponse."))
        );
        if truncated {
            assert!(matches!(
                events.last(),
                Some(Err(InferenceError::Protocol(_)))
            ));
        } else {
            let Some(Ok(DriverEvent::Completed(result))) = events.last() else {
                panic!("missing Chat result")
            };
            assert_eq!(result.text, "Réponse.");
            assert_eq!(result.usage.input_tokens, 12);
            assert_eq!(result.usage.output_tokens, 4);
        }
        assert!(provider.requests.try_recv().is_err());
    }
}

#[tokio::test]
async fn ollama_keeps_the_compatibility_endpoint_and_optional_credential() {
    let mut provider = sse_provider(chat_fixture(false)).await;
    let driver = RigDriver::new(RigProviderSettings {
        protocol: RigProtocol::for_provider("ollama", None).unwrap(),
        base_url: format!("{}/", provider.base_url),
        api_key: String::new(),
        model: "qwen3".into(),
    })
    .unwrap();
    for (effort, expected) in [
        ("none", "none"),
        ("minimal", "low"),
        ("low", "low"),
        ("medium", "medium"),
        ("high", "high"),
        ("xhigh", "high"),
        ("max", "high"),
    ] {
        let mut input = request();
        input.parameters.additional = json!({"reasoning":{"effort":effort,"summary":"auto"},
            "parallel_tool_calls":true,"user":"fixture","store":true,"metadata":{"trace":"private"}
        })
        .as_object()
        .unwrap()
        .clone();
        driver.validate_request(&input).unwrap();
        let events = driver.stream(input).collect::<Vec<_>>().await;
        let sent = provider.requests.try_recv().unwrap();
        assert_eq!(sent.path, "/v1/chat/completions");
        assert_eq!(sent.body["model"], "qwen3");
        assert_eq!(sent.body["reasoning_effort"], expected);
        assert_eq!(sent.body["user"], "fixture");
        for key in ["parallel_tool_calls", "reasoning", "store", "metadata"] {
            assert!(sent.body.get(key).is_none());
        }
        assert!(!sent.headers.contains_key("authorization"));
        assert!(
            matches!(events.last(), Some(Ok(DriverEvent::Completed(result)))
        if result.text == "Réponse.")
        );
    }
    let mut invalid = request();
    invalid
        .parameters
        .additional
        .insert("reasoning_effort".into(), json!("unsupported"));
    assert!(driver.validate_request(&invalid).is_err());
    assert!(provider.requests.try_recv().is_err());
}

#[tokio::test]
async fn codex_uses_its_native_responses_contract_for_the_configured_variant() {
    use base64::{Engine, engine::general_purpose::STANDARD};
    let item = json!({"type": "message", "id": "msg_fixture", "role": "assistant", "status": "completed",
        "content": [{"type": "output_text", "text": "Résultat synthétique.", "annotations": []}]
    });
    let fixture = event_stream(vec![
        json!({"type":"response.output_item.done","output_index":0,"item":item}),
        json!({"type":"response.completed","response":{
            "id":"resp_fixture","object":"response","model":"gpt-5.3-codex","status":"completed",
            "output":[item],"usage":{"input_tokens":11,"output_tokens":4,"total_tokens":15}
        }}),
    ]);
    let mut provider = sse_provider(fixture).await;
    let base = provider.base_url.strip_suffix("/v1").unwrap();
    let driver = RigDriver::codex_at_endpoint(
        &format!("{base}/backend-api/codex/"),
        "gpt-5.3-codex:fast".into(),
        "synthetic-oauth-access".into(),
        Some("synthetic-oauth-account".into()),
    )
    .unwrap();
    let mut input = request();
    input.parameters.temperature = Some(0.7);
    input.parameters.top_p = Some(0.9);
    let mut turn = ToolTurn::default();
    for name in ["console_status", "work_get"] {
        turn.definitions.push((name.into(), name.into(), json!({"type":"object","properties":{}})));
    }
    turn.attach_desktop_frame(STANDARD.decode(image::JPEG).unwrap()).unwrap();
    let events = driver.physical_call().with_tools(turn).stream(input).collect::<Vec<_>>().await;
    let sent = provider.requests.try_recv().unwrap();
    assert_eq!(sent.path, "/backend-api/codex/responses");
    let images = sent.body["input"].as_array().unwrap().iter()
        .filter_map(|m| m["content"].as_array()).flatten()
        .filter(|part| part["type"] == "input_image")
        .map(|part| part["image_url"].as_str().unwrap()).collect::<Vec<_>>();
    assert_eq!(images, [format!("data:image/jpeg;base64,{}", image::JPEG)]);
    assert_eq!(sent.body["parallel_tool_calls"], false);
    assert_eq!(
        sent.headers["authorization"],
        "Bearer synthetic-oauth-access"
    );
    assert_eq!(
        sent.headers["chatgpt-account-id"],
        "synthetic-oauth-account"
    );
    assert_eq!(sent.headers["originator"], "codex_cli_rs");
    assert_eq!(sent.headers["user-agent"], "codex_cli_rs/0.0.0 (Galaris)");
    assert_eq!(sent.body["model"], "gpt-5.3-codex");
    assert_eq!(sent.body["service_tier"], "priority");
    assert_eq!(sent.body["stream"], true);
    assert_eq!(sent.body["store"], false);
    assert!(
        sent.body["instructions"]
            .as_str()
            .unwrap()
            .contains("Instruction synthétique")
    );
    for unsupported in ["temperature", "top_p", "max_output_tokens"] {
        assert!(sent.body.get(unsupported).is_none());
    }
    let Some(Ok(DriverEvent::Completed(result))) = events.last() else {
        panic!("Missing Codex result")
    };
    assert_eq!(result.text, "Résultat synthétique.");
    assert_eq!(result.usage.input_tokens, 11);
    assert_eq!(result.usage.output_tokens, 4);
    assert!(provider.requests.try_recv().is_err());
}

#[tokio::test]
async fn codex_deep_requests_and_streams_visible_summary_before_the_answer() {
    let summary = json!({"type":"reasoning","id":"rs_fixture","summary":[{"type":"summary_text","text":"Checking context"}]});
    let answer = json!({"type":"message","id":"msg_fixture","role":"assistant","status":"completed",
        "content":[{"type":"output_text","text":"Ready","annotations":[]}]});
    let mut provider = sse_provider(event_stream(vec![
        json!({"type":"response.output_item.added","output_index":0,"item":{"id":"rs_fixture","type":"reasoning","summary":[]}}),
        json!({"type":"response.reasoning_summary_text.delta","item_id":"rs_fixture","output_index":0,"summary_index":0,"delta":"Checking "}),
        json!({"type":"response.reasoning_summary_text.delta","item_id":"rs_fixture","output_index":0,"summary_index":0,"delta":"context"}),
        json!({"type":"response.output_item.done","output_index":0,"item":summary}),
        json!({"type":"response.output_item.done","output_index":1,"item":answer}),
        json!({"type":"response.completed","response":{"id":"resp_fixture","object":"response",
            "model":"gpt-5.3-codex","status":"completed","output":[summary,answer],
            "usage":{"input_tokens":11,"output_tokens":4,"total_tokens":15}}}),
    ])).await;
    let base = provider.base_url.strip_suffix("/v1").unwrap();
    let driver = RigDriver::codex_at_endpoint(
        &format!("{base}/backend-api/codex/"), "gpt-5.3-codex".into(), "synthetic".into(), None,
    ).unwrap();
    let mut input = request();
    input.origin = InferenceOrigin::Deep { session_id: Uuid::new_v4(), submission_id: input.run_id };
    let events = driver.physical_call().stream(input).collect::<Vec<_>>().await;
    let sent = provider.requests.try_recv().unwrap();
    assert_eq!(sent.body["reasoning"]["summary"], "auto");
    let mut parts = Vec::new();
    for event in events {
        match event.unwrap() {
            DriverEvent::Message(m) if m.tool_name.as_deref() == Some("thinking") && m.stream_mode == StreamMode::Delta => parts.push(m.content),
            DriverEvent::Completed(result) => assert_eq!(result.text, "Ready"),
            _ => {}
        }
    }
    assert_eq!(parts, ["Checking ", "context"]);
}

#[tokio::test]
async fn codex_retry_evidence_requires_a_real_http_401_before_output() {
    let error =
        json!({"type": "error", "error": {"code": 401, "message": "Synthetic credential error"}});
    let partial = event_stream(vec![
        json!({"type": "response.output_item.added", "output_index": 0, "item": {
            "type": "message", "id": "msg_fixture", "role": "assistant", "content": []
        }}),
        json!({"type": "response.output_text.delta", "output_index": 0, "content_index": 0,
            "delta": "Already committed"}),
        error.clone(),
    ]);
    for (status, headers, body, rejected, profile) in [
        (
            StatusCode::UNAUTHORIZED,
            HeaderMap::new(),
            error.to_string(),
            true,
            None,
        ),
        (
            StatusCode::FORBIDDEN,
            HeaderMap::new(),
            error.to_string(),
            false,
            Some(ProfileFallbackReason::Http(403)),
        ),
        (
            StatusCode::OK,
            event_stream_headers(),
            event_stream(vec![error]),
            false,
            None,
        ),
        (StatusCode::OK, event_stream_headers(), partial, false, None),
    ] {
        let mut provider = mock_provider(status, headers, body).await;
        let base = provider.base_url.strip_suffix("/v1").unwrap();
        let driver = RigDriver::codex_at_endpoint(
            base,
            "gpt-5.3-codex".into(),
            "synthetic-oauth-access".into(),
            Some("synthetic-oauth-account".into()),
        )
        .unwrap();
        let physical = driver.physical_call();
        assert!(!physical.codex_auth_rejected());
        let events = physical.stream(request()).collect::<Vec<_>>().await;
        assert_eq!(physical.codex_auth_rejected(), rejected, "{status}");
        assert_eq!(physical.eligible_profile_failure(), profile, "{status}");
        assert!(events.iter().any(|event| matches!(event, Err(_))));
        assert_eq!(provider.requests.try_recv().unwrap().path, "/responses");
        assert!(provider.requests.try_recv().is_err());
    }

    let provider = mock_provider(StatusCode::UNAUTHORIZED, HeaderMap::new(), "{}".into()).await;
    let ordinary = driver(&provider, RigProtocol::OpenAiResponses, "gpt-4.1-mini");
    let physical = ordinary.physical_call();
    assert!(matches!(
        physical.stream(request()).next().await,
        Some(Err(_))
    ));
    assert!(!physical.codex_auth_rejected());
    assert_eq!(
        physical.eligible_profile_failure(),
        Some(ProfileFallbackReason::Http(401))
    );
}

#[tokio::test]
async fn chat_reassembles_structured_output_without_dispatching_a_tool() {
    let expected_schema = json!({"additionalProperties": false,
        "properties": {"decision": {"type": "boolean"}}, "required": ["decision"], "type": "object"});
    let chunk = |index: u8, delta: Value, finish_reason: Value| {
        json!({
            "id": "chatcmpl_synthetic", "object": "chat.completion.chunk", "created": 1,
            "model": "gpt-4.1-mini", "choices": [{"index": index, "delta": delta, "finish_reason": finish_reason}]
        })
    };
    let valid_arguments = r#"{"decision": true}"#;
    for (protocol, name, continuation, arguments, valid) in [
        (
            RigProtocol::OpenAiChat,
            "final_result",
            (0, 0, None, None),
            valid_arguments,
            true,
        ),
        (
            RigProtocol::OpenAiChat,
            "final_",
            (0, 0, None, Some("result")),
            valid_arguments,
            true,
        ),
        (
            RigProtocol::OpenAiChat,
            "final_",
            (1, 0, None, Some("result")),
            valid_arguments,
            false,
        ),
        (
            RigProtocol::OpenAiChat,
            "final_",
            (0, 1, None, Some("result")),
            valid_arguments,
            false,
        ),
        (
            RigProtocol::OpenAiChat,
            "final_",
            (0, 0, Some("different_call"), Some("result")),
            valid_arguments,
            false,
        ),
        (
            RigProtocol::OpenAiChat,
            "final_",
            (0, 0, None, Some("final_result")),
            valid_arguments,
            false,
        ),
        (
            RigProtocol::OpenAiChat,
            "other_result",
            (0, 0, None, None),
            valid_arguments,
            false,
        ),
        (
            RigProtocol::for_provider("openai_compatible", None).unwrap(),
            "final_result",
            (0, 0, None, None),
            r#"{"decision":"#,
            false,
        ),
    ] {
        let split = 8;
        let start = chunk(
            0,
            json!({"role": "assistant", "tool_calls": [
                {"index": 0, "id": "call_synthetic", "type": "function",
                 "function": {"name": name, "arguments": &arguments[..split]}}
            ]}),
            Value::Null,
        );
        let (choice_index, tool_index, id, name_delta) = continuation;
        let mut delta_call =
            json!({"index": tool_index, "function": {"arguments": &arguments[split..]}});
        if let Some(id) = id {
            delta_call["id"] = json!(id);
        }
        if let Some(name) = name_delta {
            delta_call["function"]["name"] = json!(name);
        }
        let delta = chunk(
            choice_index,
            json!({"tool_calls": [delta_call]}),
            Value::Null,
        );
        let end = chunk(0, json!({}), json!("tool_calls"));
        let mut provider = sse_provider(format!(
            "data: {start}\n\ndata: {delta}\n\ndata: {end}\n\ndata: [DONE]\n\n"
        ))
        .await;
        let mut input = request();
        input.output = Output::ToolJson {
            name: "final_result".into(),
            schema: expected_schema.clone(),
        };
        let events = driver(&provider, protocol, "gpt-4.1-mini")
            .stream(input)
            .collect::<Vec<_>>()
            .await;
        let sent = provider.requests.try_recv().unwrap();
        assert_eq!(sent.body["tool_choice"], "required");
        assert_eq!(
            sent.body["tools"],
            json!([{"type": "function", "function": {
                "name": "final_result", "description": "The final response which ends this conversation",
                "parameters": expected_schema, "strict": true
            }}])
        );
        match events.as_slice() {
            [Ok(DriverEvent::Completed(result))] => {
                assert_eq!(result.finish_reason.as_deref(), Some("tool_calls"));
                assert_eq!(
                    result.structured_output,
                    valid.then(|| json!({"decision": true}))
                );
            }
            [Err(InferenceError::Protocol(_))] if !valid => {}
            _ => panic!("Structured result emitted an unexpected event"),
        }
    }
}

#[tokio::test]
async fn native_anthropic_returns_tool_json_as_structured_output() {
    let fixture = event_stream(vec![
        json!({"type": "message_start", "message": {"id": "msg_synthetic", "type": "message",
            "role": "assistant", "model": "claude-sonnet-4-6", "content": [],
            "usage": {"input_tokens": 9}}}),
        json!({"type": "content_block_start", "index": 0, "content_block": {"type": "tool_use",
            "id": "toolu_synthetic", "name": "final_result", "input": {}}}),
        json!({"type": "content_block_delta", "index": 0,
            "delta": {"type": "input_json_delta", "partial_json": "{\"decision\":"}}),
        json!({"type": "content_block_delta", "index": 0,
            "delta": {"type": "input_json_delta", "partial_json": "true}"}}),
        json!({"type": "content_block_stop", "index": 0}),
        json!({"type": "message_delta", "delta": {"stop_reason": "tool_use"},
            "usage": {"output_tokens": 3}}),
        json!({"type": "message_stop"}),
    ]);
    let mut provider = sse_provider(fixture).await;
    let expected_schema = json!({"additionalProperties": false,
        "properties": {"decision": {"type": "boolean"}}, "required": ["decision"], "type": "object"});
    let mut input = request();
    input.output = Output::ToolJson {
        name: "final_result".into(),
        schema: expected_schema.clone(),
    };
    let events = driver(&provider, RigProtocol::Anthropic, "claude-sonnet-4-6")
        .stream(input)
        .map(Result::unwrap)
        .collect::<Vec<_>>()
        .await;
    let [DriverEvent::Completed(result)] = events.as_slice() else {
        panic!("Structured result emitted an unexpected event")
    };
    assert_eq!(result.finish_reason.as_deref(), Some("tool_calls"));
    assert_eq!(result.structured_output, Some(json!({"decision": true})));
    let sent = provider.requests.try_recv().unwrap();
    assert_eq!(sent.body["tool_choice"], json!({"type": "any"}));
    assert_eq!(
        sent.body["tools"],
        json!([{
            "name": "final_result", "description": "The final response which ends this conversation",
            "input_schema": expected_schema
        }])
    );
}

#[tokio::test]
async fn native_tools_preserve_optional_arguments_and_open_objects_on_text_turns() {
    let schema = json!({
        "type":"object", "additionalProperties":false,
        "properties":{
            "name":{"type":"string"},
            "values":{"type":"object","additionalProperties":{"type":"integer"}}
        },
        "required":["name"]
    });
    for (protocol, path) in [
        (RigProtocol::OpenAiChat, "/tools/0/function"),
        (RigProtocol::OpenAiResponses, "/tools/0"),
        (
            RigProtocol::Compatible {
                dialect: &CUSTOM,
                responses: false,
            },
            "/tools/0/function",
        ),
    ] {
        let mut provider =
            mock_provider(StatusCode::BAD_REQUEST, HeaderMap::new(), "{}".into()).await;
        let driver = driver(&provider, protocol, "gpt-4.1-mini");
        let mut turn = ToolTurn::default();
        turn.definitions
            .push(("lookup".into(), "Look up a value".into(), schema.clone()));
        let call = driver.physical_call().with_tools(turn);
        let _ = call.stream(request()).collect::<Vec<_>>().await;
        let request = provider.requests.try_recv().unwrap().body;
        let tool = request.pointer(path).unwrap();
        assert_eq!(tool["parameters"]["required"], json!(["name"]));
        assert_eq!(
            tool["parameters"]["properties"]["values"]["additionalProperties"],
            json!({"type":"integer"})
        );
        assert_ne!(tool["strict"], true);
        if protocol == RigProtocol::OpenAiResponses {
            assert_eq!(tool["strict"], false);
        }
    }
}

#[tokio::test]
async fn registered_process_tool_does_not_close_open_dictionaries() {
    for (protocol, tool_path) in [
        (RigProtocol::OpenAiChat, "/tools/0/function"),
        (RigProtocol::OpenAiResponses, "/tools/0"),
    ] {
        let mut provider =
            mock_provider(StatusCode::BAD_REQUEST, HeaderMap::new(), "{}".into()).await;
        let mut input = request();
        input.output = Output::Registered {
            spec: StructuredOutputSpec::specification(
                "galaris.process.work-answer/v1",
                StructuredMode::Tool,
                serde_json::Map::new(),
            )
            .unwrap(),
        };
        let expected = InferenceFacade::request_for_driver(&input).unwrap();
        let Output::ToolJson { mut schema, .. } = expected.output else {
            panic!("Expected an output tool.");
        };
        schema["properties"]["output"]["properties"] = json!({});
        let driver = driver(&provider, protocol, "gpt-4.1-mini");
        driver.validate_request(&input).unwrap();
        let result = InferenceFacade::run(&driver, input).await;
        assert!(
            !result.success,
            "The synthetic provider rejected the request."
        );
        let sent = provider.requests.try_recv().unwrap();
        let tool = sent.body.pointer(tool_path).unwrap();
        assert_eq!(sent.body["tool_choice"], "required");
        assert_eq!(tool["name"], "final_result");
        assert_ne!(tool["strict"], true);
        assert_eq!(tool["parameters"], schema);
        assert_eq!(
            tool["parameters"]["properties"]["output"]["additionalProperties"],
            json!({"$ref":"#/$defs/JsonValue"})
        );
        if protocol == RigProtocol::OpenAiResponses {
            assert_eq!(tool["strict"], false, "Responses defaults to strict.");
        }
    }
}

fn responses_text_stream(model: &str, answer: &str) -> String {
    let item = json!({"type":"message","id":"msg_synthetic","role":"assistant","status":"completed",
        "content":[{"type":"output_text","text":answer,"annotations":[]}]
    });
    event_stream(vec![
        json!({"type":"response.output_item.added","output_index":0,"item":{
            "type":"message","id":"msg_synthetic","role":"assistant","content":[]
        }}),
        json!({"type":"response.output_text.delta","output_index":0,"content_index":0,"delta":answer}),
        json!({"type":"response.output_item.done","output_index":0,"item":item}),
        json!({"type":"response.completed","response":{
            "id":"resp_synthetic","object":"response","model":model,
            "status":"completed","output":[item],
            "usage":{"input_tokens":9,"output_tokens":4,"total_tokens":13}
        }}),
    ])
}

#[tokio::test]
async fn responses_apply_schema_and_disable_storage() {
    let fixture = responses_text_stream("gpt-4.1-mini", r#"{"answer":"ok"}"#);
    let mut provider = sse_provider(fixture).await;
    let mut input = request();
    input.output = Output::Json {
        name: "test_answer".into(),
        schema: json!({"type":"object","properties":{"answer":{"type":"string"}},
            "required":["answer"],"additionalProperties":false}),
    };
    let events = driver(&provider, RigProtocol::OpenAiResponses, "gpt-4.1-mini")
        .stream(input)
        .map(Result::unwrap)
        .collect::<Vec<_>>()
        .await;
    let sent = provider.requests.try_recv().unwrap();
    assert_eq!(sent.path, "/v1/responses");
    assert_eq!(sent.body["model"], "gpt-4.1-mini");
    assert_eq!(sent.body["store"], false);
    assert_eq!(sent.body["max_output_tokens"], 64);
    assert_eq!(sent.body["text"]["format"]["name"], "test_answer");
    assert_eq!(
        sent.body["text"]["format"]["schema"]["required"],
        json!(["answer"])
    );
    let Some(DriverEvent::Completed(result)) = events.last() else {
        panic!("missing Responses result")
    };
    assert_eq!(result.structured_output, Some(json!({"answer":"ok"})));
    assert_eq!(result.usage.output_tokens, 4);
}

#[tokio::test]
async fn openai_responses_applies_the_published_limit_to_small_text_and_tool_requests() {
    let text = Output::Text;
    let plan = Output::ToolJson {
        name: "final_result".into(),
        schema: json!({"type":"object","properties":{
            "steps":{"type":"array","items":{"type":"string"}}
        },"required":["steps"],"additionalProperties":false}),
    };
    let long_text = "x".repeat(70 * 1024);
    let large_plan = Output::ToolJson {
        name: "final_result".into(),
        schema: json!({"type":"object","properties":{
            "steps":{"type":"array","items":{"type":"string","description":long_text}}
        },"required":["steps"],"additionalProperties":false}),
    };
    let cases = [
        ("gpt-4.1-mini", None, text.clone(), "", Some(32768), false),
        ("gpt-4.1-mini", None, plan, "", Some(32768), true),
        (
            "gpt-4.1-mini",
            Some(128),
            text.clone(),
            "",
            Some(128),
            false,
        ),
        (
            "synthetic-unlisted-model",
            None,
            text.clone(),
            "",
            None,
            false,
        ),
        ("gpt-4.1-mini", None, text, long_text.as_str(), None, false),
        ("gpt-4.1-mini", None, large_plan, "", None, true),
    ];
    let mut provider = mock_provider(StatusCode::BAD_REQUEST, HeaderMap::new(), "{}".into()).await;
    for (model, limit, output, prompt, expected, has_tool) in cases {
        let driver = driver(&provider, RigProtocol::OpenAiResponses, model);
        let mut input = request();
        input.parameters.max_output_tokens = limit;
        input.output = output;
        input.prompt.push_str(prompt);
        driver.validate_request(&input).unwrap();
        let events = driver.stream(input).collect::<Vec<_>>().await;
        assert!(matches!(
            events.as_slice(),
            [Err(InferenceError::Provider(_))]
        ));
        let sent = provider.requests.try_recv().unwrap();
        assert_eq!(sent.path, "/v1/responses");
        assert_eq!(sent.body["model"], model);
        assert_eq!(
            sent.body.get("max_output_tokens").and_then(Value::as_u64),
            expected
        );
        assert_eq!(sent.body.pointer("/tools/0/name").is_some(), has_tool);
        assert!(provider.requests.try_recv().is_err());
    }
    // Client tools are attached at physical dispatch, after the abstract
    // prompt has been validated. They consume the same local context.
    for (protocol, description, limit, expected) in [
        (RigProtocol::OpenAiResponses, long_text.as_str(), None, None),
        (
            RigProtocol::OpenAiResponses,
            long_text.as_str(),
            Some(512),
            Some(512),
        ),
        (RigProtocol::OpenAiChat, "Read test data", None, Some(32768)),
        (RigProtocol::OpenAiChat, long_text.as_str(), None, None),
    ] {
        let driver = driver(&provider, protocol, "gpt-4.1-mini");
        let mut input = request();
        input.parameters.max_output_tokens = limit;
        let mut turn = ToolTurn::default();
        turn.preserve_client_history = true;
        turn.definitions.push((
            "lookup".into(),
            description.to_owned(),
            json!({"type":"object","properties":{},"additionalProperties":false}),
        ));
        let physical = driver.physical_call().with_tools(turn);
        let _events = physical.stream(input).collect::<Vec<_>>().await;
        let body = provider.requests.try_recv().unwrap().body;
        assert_eq!(body["tools"].as_array().unwrap().len(), 1);
        let budget = ["max_output_tokens", "max_completion_tokens", "max_tokens"]
            .into_iter()
            .find_map(|key| body[key].as_u64());
        assert_eq!(
            budget, expected,
            "declared generation capacity for {protocol:?}"
        );
    }
}

#[tokio::test]
async fn openrouter_retains_reported_cost_and_no_price_for_unknown_cost() {
    for (charges, expected) in [
        (
            json!({"cost": 0, "cost_details": {"upstream_inference_cost": 2.0}}),
            Some(0.0),
        ),
        (
            json!({"cost_details": {"upstream_inference_cost": "0.001"}}),
            Some(0.001),
        ),
        (json!({"cost": "invalid"}), None),
    ] {
        let item = json!({"type":"message","id":"msg_synthetic","role":"assistant","status":"completed",
            "content":[{"type":"output_text","text":"Réponse.","annotations":[]}]
        });
        let mut usage = json!({"input_tokens": 9, "output_tokens": 4});
        usage
            .as_object_mut()
            .unwrap()
            .extend(charges.as_object().unwrap().clone());
        let fixture = event_stream(vec![
            json!({"type":"response.output_item.done","output_index":0,"item":item}),
            json!({"type":"response.completed","response":{
                "id":"resp_synthetic","object":"response","model":"openai/gpt-4.1-mini",
                "status":"completed","output":[item],"usage":usage
            }}),
        ]);
        let provider = sse_provider(fixture).await;
        let protocol = RigProtocol::for_provider("openai_compatible", Some("openrouter")).unwrap();
        let events = driver(&provider, protocol, "openai/gpt-4.1-mini")
            .stream(request())
            .map(Result::unwrap)
            .collect::<Vec<_>>()
            .await;
        let Some(DriverEvent::Completed(result)) = events.last() else {
            panic!("missing OpenRouter result")
        };
        assert_eq!(result.usage.token_quality, UsageQuality::Exact);
        assert_eq!(result.usage.cost, expected.unwrap_or_default());
        assert_eq!(
            result.usage.cost_quality,
            if expected.is_some() {
                UsageQuality::Exact
            } else {
                UsageQuality::Unknown
            }
        );
    }
}

#[tokio::test]
async fn inferred_chat_protocol_keeps_the_case_of_the_saved_version_path() {
    let mut provider = sse_provider(chat_fixture(false)).await;
    let model = RigDriver::with_saved_endpoint(RigProviderSettings {
        protocol: RigProtocol::for_provider("openai_compatible", Some("together")).unwrap(),
        base_url: format!("{}/V1", provider.base_url.trim_end_matches("/v1")),
        api_key: "synthetic-key".into(),
        model: "synthetic-model".into(),
    })
    .unwrap();
    let _events = model.stream(request()).collect::<Vec<_>>().await;
    let received = provider.requests.try_recv().unwrap();
    assert_eq!(received.path, "/V1/chat/completions");
    assert_eq!(received.headers["authorization"], "Bearer synthetic-key");
}

#[tokio::test]
async fn inferred_perplexity_protocol_keeps_the_saved_root_endpoint() {
    let mut provider = mock_provider(StatusCode::NOT_FOUND, HeaderMap::new(), "{}".into()).await;
    let model = RigDriver::with_saved_endpoint(RigProviderSettings {
        protocol: RigProtocol::for_provider("openai_compatible", Some("perplexity")).unwrap(),
        base_url: provider.base_url.trim_end_matches("/v1").into(),
        api_key: "synthetic-key".into(),
        model: "sonar".into(),
    })
    .unwrap();
    let call = model.physical_call();
    assert!(matches!(
        call.stream(request()).next().await,
        Some(Err(InferenceError::Provider(_)))
    ));
    assert_eq!(call.chat_fallback_status(), Some(404));
    let first = provider.requests.try_recv().unwrap();
    assert_eq!(first.path, "/responses");
    assert_eq!(first.headers["authorization"], "Bearer synthetic-key");

    let alternate = model.alternate_chat().unwrap();
    assert!(matches!(
        alternate.stream(request()).next().await,
        Some(Err(InferenceError::Provider(_)))
    ));
    let follow_up = provider.requests.try_recv().unwrap();
    assert_eq!(follow_up.path, "/chat/completions");
    assert_eq!(
        follow_up.headers["authorization"],
        first.headers["authorization"]
    );
}

#[tokio::test]
async fn perplexity_exposes_only_qualified_http_rejections_and_never_automatically_retries() {
    let protocol = RigProtocol::for_provider("openai_compatible", Some("perplexity")).unwrap();
    let private_error = r#"{"error":{"message":"Synthetic private provider detail","status":404}}"#;
    for (status, fallback) in [
        (StatusCode::BAD_REQUEST, true),
        (StatusCode::NOT_FOUND, true),
        (StatusCode::UNPROCESSABLE_ENTITY, true),
        (StatusCode::UNAUTHORIZED, false),
        (StatusCode::TOO_MANY_REQUESTS, false),
        (StatusCode::BAD_GATEWAY, false),
    ] {
        let mut provider = mock_provider_with_chat(
            (status, HeaderMap::new(), private_error.to_owned()),
            Some((StatusCode::OK, event_stream_headers(), chat_fixture(false))),
        )
        .await;
        let model = driver(&provider, protocol, "sonar");
        let call = model.physical_call();
        assert_eq!(call.chat_fallback_status(), None);
        let events = call.stream(request()).collect::<Vec<_>>().await;
        assert!(
            matches!(events.as_slice(), [Err(InferenceError::Provider(message))]
            if !message.contains("Synthetic private"))
        );
        assert_eq!(
            call.chat_fallback_status(),
            fallback.then(|| status.as_u16())
        );
        let responses = provider.requests.try_recv().unwrap();
        assert_eq!(responses.path, "/v1/responses");
        assert_eq!(responses.body["model"], "sonar");
        assert!(provider.requests.try_recv().is_err());
        assert!(matches!(
            call.stream(request()).next().await,
            Some(Err(InferenceError::InvalidRequest(_)))
        ));
        assert!(provider.requests.try_recv().is_err());

        if status == StatusCode::NOT_FOUND {
            let alternate = model.alternate_chat().unwrap();
            assert!(alternate.alternate_chat().is_none());
            let events = alternate.stream(request()).collect::<Vec<_>>().await;
            let chat = provider.requests.try_recv().unwrap();
            assert_eq!(chat.path, "/v1/chat/completions");
            assert_eq!(chat.body["model"], responses.body["model"]);
            assert_eq!(
                chat.headers["authorization"],
                responses.headers["authorization"]
            );
            assert!(
                matches!(events.last(), Some(Ok(DriverEvent::Completed(result)))
                if result.text == "Réponse.")
            );
            assert!(provider.requests.try_recv().is_err());
        }
    }

    let mut provider = mock_provider(
        StatusCode::NOT_FOUND,
        HeaderMap::new(),
        private_error.into(),
    )
    .await;
    let other = driver(&provider, RigProtocol::OpenAiResponses, "gpt-4.1-mini");
    assert!(other.alternate_chat().is_none());
    let other_call = other.physical_call();
    assert!(matches!(
        other_call.stream(request()).next().await,
        Some(Err(InferenceError::Provider(_)))
    ));
    assert_eq!(other_call.chat_fallback_status(), None);
    assert_eq!(provider.requests.try_recv().unwrap().path, "/v1/responses");
    assert!(provider.requests.try_recv().is_err());
}

#[tokio::test]
async fn perplexity_never_falls_back_after_a_successful_http_open() {
    let protocol = RigProtocol::for_provider("openai_compatible", Some("perplexity")).unwrap();
    let failed = event_stream(vec![
        json!({"type": "response.output_item.added", "output_index": 0, "item": {
            "type": "message", "id": "msg_synthetic", "role": "assistant", "content": []
        }}),
        json!({"type": "response.output_text.delta", "output_index": 0, "content_index": 0,
            "delta": "Réponse partielle."}),
        json!({"type": "response.failed", "response": {
            "id": "resp_synthetic", "status": "failed", "error": {"code": "404", "message": "Synthetic detail"}
        }}),
    ]);
    for (fixture, visible) in [
        ("data: invalid json\n\n".to_owned(), false),
        (
            event_stream(vec![
                json!({"type": "error", "error": {"code": 404, "message": "Synthetic detail"}}),
            ]),
            false,
        ),
        (failed, true),
    ] {
        let mut provider = sse_provider(fixture).await;
        let model = driver(&provider, protocol, "sonar");
        let call = model.physical_call();
        let events = call.stream(request()).collect::<Vec<_>>().await;
        assert_eq!(call.chat_fallback_status(), None);
        assert_eq!(call.eligible_profile_failure(), None);
        assert_eq!(
            events
                .iter()
                .any(|event| matches!(event, Ok(DriverEvent::Message(message))
            if message.content == "Réponse partielle.")),
            visible
        );
        assert!(matches!(
            events.last(),
            Some(Err(_)) | Some(Ok(DriverEvent::Completed(_)))
        ));
        assert_eq!(provider.requests.try_recv().unwrap().path, "/v1/responses");
        assert!(provider.requests.try_recv().is_err());
    }
}

#[tokio::test]
async fn profile_fallback_keeps_only_allowlisted_transport_evidence() {
    let statuses = [
        (401, true),
        (402, true),
        (403, true),
        (404, true),
        (408, true),
        (429, true),
        (500, true),
        (502, true),
        (503, true),
        (504, true),
        (529, true),
        (400, false),
        (422, false),
        (418, false),
        (307, false),
    ];
    for (status, eligible) in statuses {
        let mut provider = mock_provider(
            StatusCode::from_u16(status).unwrap(),
            HeaderMap::new(),
            r#"{"error":{"code":"overloaded_error","message":"private fixture"}}"#.into(),
        )
        .await;
        let model = driver(&provider, RigProtocol::OpenAiResponses, "gpt-4.1-mini");
        let physical = model.physical_call();
        let events = physical.stream(request()).collect::<Vec<_>>().await;
        assert!(matches!(
            events.as_slice(),
            [Err(InferenceError::Provider(_))]
        ));
        assert_eq!(physical.chat_fallback_status(), None);
        assert_eq!(
            physical.eligible_profile_failure(),
            eligible.then_some(ProfileFallbackReason::Http(status))
        );
        assert_eq!(provider.requests.try_recv().unwrap().path, "/v1/responses");
        assert!(provider.requests.try_recv().is_err());
    }

    for (code, expected) in [
        ("overloaded_error", Some(ProfileFallbackReason::Unavailable)),
        ("insufficient_quota", Some(ProfileFallbackReason::Quota)),
        ("usage_limit_reached", Some(ProfileFallbackReason::Quota)),
        ("rate_limit_exceeded", Some(ProfileFallbackReason::Quota)),
        ("invalid_function_parameters", None),
        ("private fixture", None),
    ] {
        let mut provider = sse_provider(event_stream(vec![json!({
            "type": "error", "error": {"code": code, "message": "insufficient_quota"}
        })]))
        .await;
        let model = driver(&provider, RigProtocol::OpenAiResponses, "gpt-4.1-mini");
        let physical = model.physical_call();
        assert!(matches!(
            physical.stream(request()).next().await,
            Some(Err(InferenceError::Provider(_)))
        ));
        assert_eq!(physical.chat_fallback_status(), None);
        assert_eq!(physical.eligible_profile_failure(), expected, "{code}");
        assert_eq!(provider.requests.try_recv().unwrap().path, "/v1/responses");
    }
}

#[tokio::test]
async fn a_request_cannot_override_the_resolved_model() {
    let mut provider = sse_provider(chat_fixture(false)).await;
    let mut input = request();
    input
        .parameters
        .additional
        .insert("model".into(), json!("other-model"));
    let events = driver(&provider, RigProtocol::OpenAiChat, "gpt-4.1-mini")
        .stream(input)
        .collect::<Vec<_>>()
        .await;
    assert!(matches!(
        events.as_slice(),
        [Err(InferenceError::InvalidRequest(_))]
    ));
    assert!(provider.requests.try_recv().is_err());
}

#[tokio::test]
async fn temperature_follows_the_selected_model_and_its_reasoning_mode() {
    let deepseek = RigProtocol::for_provider("openai_compatible", Some("deepseek")).unwrap();
    let grok = RigProtocol::for_provider("openai_compatible", Some("xai")).unwrap();
    let groq = RigProtocol::for_provider("openai_compatible", Some("groq")).unwrap();
    let fireworks = RigProtocol::for_provider("openai_compatible", Some("fireworks")).unwrap();
    let nvidia = RigProtocol::for_provider("openai_compatible", Some("nvidia")).unwrap();
    let together = RigProtocol::for_provider("openai_compatible", Some("together")).unwrap();
    let cases = [
        (
            RigProtocol::OpenAiResponses,
            "gpt-4.1-mini",
            None,
            Some(0.0),
            Some(0.0),
        ),
        (
            RigProtocol::OpenAiResponses,
            "gpt-4.1-mini",
            None,
            Some(0.4),
            Some(0.4),
        ),
        (
            RigProtocol::OpenAiResponses,
            "gpt-4.1-mini",
            None,
            None,
            None,
        ),
        (RigProtocol::OpenAiResponses, "o3", None, Some(0.0), None),
        (
            RigProtocol::OpenAiChat,
            "o3-2025-04-16",
            None,
            Some(0.0),
            None,
        ),
        (
            RigProtocol::OpenAiResponses,
            "gpt-5",
            Some("high"),
            Some(0.0),
            None,
        ),
        (
            RigProtocol::OpenAiResponses,
            "gpt-5.4",
            Some("high"),
            Some(0.0),
            None,
        ),
        (
            RigProtocol::OpenAiResponses,
            "gpt-5.4",
            Some("none"),
            Some(0.0),
            Some(0.0),
        ),
        (
            RigProtocol::OpenAiResponses,
            "gpt-5.6-sol",
            None,
            Some(0.0),
            None,
        ),
        (
            RigProtocol::OpenAiResponses,
            "gpt-5.5",
            None,
            Some(0.0),
            None,
        ),
        (
            RigProtocol::OpenAiResponses,
            "gpt-5.5",
            Some("none"),
            Some(0.0),
            Some(0.0),
        ),
        (
            RigProtocol::OpenAiResponses,
            "gpt-5.5-pro",
            None,
            Some(0.0),
            None,
        ),
        (deepseek, "deepseek-chat", None, Some(0.0), Some(0.0)),
        (deepseek, "deepseek-chat", None, Some(2.5), Some(2.0)),
        (deepseek, "deepseek-reasoner", None, Some(0.0), None),
        (deepseek, "deepseek-v4-pro", None, Some(0.0), None),
        (grok, "grok-4-6", Some("high"), Some(0.0), Some(0.0)),
        (grok, "grok-4-6", Some("high"), Some(1.5), Some(1.5)),
        (grok, "grok-4-6", Some("high"), Some(2.5), Some(2.0)),
        (groq, "openai/gpt-oss-20b", None, Some(2.5), Some(2.0)),
        (
            fireworks,
            "accounts/fireworks/models/gpt-oss-120b",
            None,
            Some(2.5),
            Some(2.0),
        ),
        (nvidia, "nvidia/fixture", None, Some(-0.5), Some(0.0)),
        (together, "openai/gpt-oss-120b", None, Some(-0.5), Some(0.0)),
        (RigProtocol::for_provider("ollama", None).unwrap(), "qwen3", None, Some(-0.5), Some(-0.5)),
        (RigProtocol::for_provider("ollama", None).unwrap(), "qwen3", None, Some(2.5), Some(2.5)),
        (RigProtocol::for_provider("ollama", None).unwrap(), "qwen3", None, None, None),
        (
            RigProtocol::Anthropic,
            "claude-sonnet-4-6",
            None,
            Some(0.0),
            Some(0.0),
        ),
        (
            RigProtocol::Anthropic,
            "claude-sonnet-4-6",
            Some("high"),
            Some(0.0),
            None,
        ),
        (
            RigProtocol::Anthropic,
            "claude-opus-4-7",
            None,
            Some(0.0),
            None,
        ),
    ];
    let mut provider = mock_provider(StatusCode::BAD_REQUEST, HeaderMap::new(), "{}".into()).await;
    for (protocol, model, effort, supplied, expected) in cases {
        let driver = driver(&provider, protocol, model);
        let mut input = request();
        input.parameters.temperature = supplied;
        input.parameters.max_output_tokens = Some(2048);
        if let Some(effort) = effort {
            input
                .parameters
                .additional
                .insert("reasoning_effort".into(), json!(effort));
        }
        driver
            .validate_request(&input)
            .unwrap_or_else(|error| panic!("{model} {effort:?}: {error}"));
        let events = driver.stream(input).collect::<Vec<_>>().await;
        assert!(matches!(
            events.as_slice(),
            [Err(InferenceError::Provider(_))]
        ));
        let sent = provider.requests.try_recv().unwrap();
        assert_eq!(sent.body["model"], model);
        assert_eq!(
            sent.body.get("temperature").and_then(Value::as_f64),
            expected,
            "{model} {effort:?}"
        );
        assert!(provider.requests.try_recv().is_err(), "{model}");
    }

    let anthropic_cases = [
        ("claude-sonnet-4-6", None, None, None, Some(0.61)),
        ("claude-sonnet-4-6", None, Some(1.5), Some(1.0), None),
        ("claude-opus-4-7", Some("high"), Some(0.4), None, None),
    ];
    for (model, effort, supplied, expected_temperature, expected_top_p) in anthropic_cases {
        let driver = driver(&provider, RigProtocol::Anthropic, model);
        let mut input = request();
        input.parameters.temperature = supplied;
        input.parameters.top_p = Some(0.61);
        input.parameters.max_output_tokens = Some(2048);
        if let Some(effort) = effort {
            input
                .parameters
                .additional
                .insert("reasoning_effort".into(), json!(effort));
        }
        driver
            .validate_request(&input)
            .unwrap_or_else(|error| panic!("{model} {effort:?}: {error}"));
        assert!(matches!(
            driver.stream(input).next().await,
            Some(Err(InferenceError::Provider(_)))
        ));
        let sent = provider.requests.try_recv().unwrap();
        assert_eq!(
            sent.body.get("temperature").and_then(Value::as_f64),
            expected_temperature
        );
        assert_eq!(
            sent.body.get("top_p").and_then(Value::as_f64),
            expected_top_p
        );
        assert!(provider.requests.try_recv().is_err(), "{model}");
    }
}

#[tokio::test]
async fn groq_endpoints_keep_the_model_specific_reasoning_effort() {
    let responses = RigProtocol::for_provider("openai_compatible", Some("groq")).unwrap();
    let chat = RigProtocol::Compatible {
        dialect: &wire::GROQ,
        responses: false,
    };
    let mut provider = mock_provider(StatusCode::BAD_REQUEST, HeaderMap::new(), "{}".into()).await;
    provider.base_url = provider.base_url.replacen("/v1", "/openai/v1", 1);
    let requested = [
        None,
        Some("none"),
        Some("minimal"),
        Some("low"),
        Some("medium"),
        Some("high"),
        Some("xhigh"),
        Some("max"),
    ];
    let graded = [
        None,
        Some("low"),
        Some("low"),
        Some("low"),
        Some("medium"),
        Some("high"),
        Some("high"),
        Some("high"),
    ];
    let toggle = [
        None,
        Some("none"),
        Some("default"),
        Some("default"),
        Some("default"),
        Some("default"),
        Some("default"),
        Some("default"),
    ];
    let always_on = [
        None,
        Some("default"),
        Some("default"),
        Some("default"),
        Some("default"),
        Some("default"),
        Some("default"),
        Some("default"),
    ];
    for (model, expected) in [
        ("openai/gpt-oss-20b", graded),
        ("openai/gpt-oss-120b", graded),
        ("qwen/qwen3-32b", toggle),
        ("qwen-qwq-32b", always_on),
        ("deepseek-r1-distill-llama-70b", always_on),
        ("llama-4-maverick-17b-128e-instruct", always_on),
        ("llama-3.1-8b-instant", [None; 8]),
    ] {
        for protocol in [responses, chat] {
            let driver = driver(&provider, protocol, model);
            for (requested, expected) in requested.into_iter().zip(expected).chain(
                matches!(model, "qwen/qwen3-32b" | "qwen-qwq-32b")
                    .then_some((Some("default"), Some("default"))),
            ) {
                let mut input = request();
                input.parameters.temperature = Some(0.0);
                input.parameters.top_p = Some(0.8);
                input.parameters.additional.extend([
                    ("seed".to_owned(), json!(51)),
                    ("user".to_owned(), json!("synthetic-user")),
                    ("logit_bias".to_owned(), json!({"1": 4})),
                    ("presence_penalty".to_owned(), json!(0.2)),
                ]);
                if let Some(requested) = requested {
                    input
                        .parameters
                        .additional
                        .insert("reasoning_effort".into(), json!(requested));
                }
                driver
                    .validate_request(&input)
                    .unwrap_or_else(|error| panic!("{protocol:?} {model} {requested:?}: {error}"));
                let events = driver.stream(input).collect::<Vec<_>>().await;
                assert!(matches!(
                    events.as_slice(),
                    [Err(InferenceError::Provider(_))]
                ));
                let sent = provider.requests.try_recv().unwrap();
                assert_eq!(sent.headers["authorization"], "Bearer synthetic-key");
                assert_eq!(sent.body["model"], model);
                assert_eq!(sent.body["temperature"], 0.0);
                assert_eq!(sent.body["top_p"], 0.8);
                assert!(sent.body.get("logit_bias").is_none());
                assert!(sent.body.get("presence_penalty").is_none());
                let effort = if protocol == responses {
                    assert_eq!(sent.path, "/openai/v1/responses");
                    assert_eq!(sent.body["max_output_tokens"], 64);
                    assert!(sent.body.get("reasoning_effort").is_none());
                    assert!(sent.body.get("user").is_none());
                    assert!(sent.body.get("seed").is_none());
                    sent.body.pointer("/reasoning/effort")
                } else {
                    assert_eq!(sent.path, "/openai/v1/chat/completions");
                    assert_eq!(sent.body["max_tokens"], 64);
                    assert!(sent.body.get("reasoning").is_none());
                    assert_eq!(sent.body["user"], "synthetic-user");
                    assert_eq!(sent.body["seed"], 51);
                    sent.body.get("reasoning_effort")
                };
                assert_eq!(
                    effort.and_then(Value::as_str),
                    expected,
                    "{model} {requested:?}"
                );
                assert!(provider.requests.try_recv().is_err());
            }
        }
    }
}

#[tokio::test]
async fn groq_omits_raw_effort_only_when_unset_or_not_supported_by_the_model() {
    let responses = RigProtocol::for_provider("openai_compatible", Some("groq")).unwrap();
    let chat = RigProtocol::Compatible {
        dialect: &wire::GROQ,
        responses: false,
    };
    let mut provider = mock_provider(StatusCode::BAD_REQUEST, HeaderMap::new(), "{}".into()).await;
    provider.base_url = provider.base_url.replacen("/v1", "/openai/v1", 1);
    for (protocol, path) in [
        (responses, "/openai/v1/responses"),
        (chat, "/openai/v1/chat/completions"),
    ] {
        for (model, supports_effort) in [
            ("llama-3.3-70b-versatile", false),
            ("openai/gpt-oss-20b", true),
        ] {
            let driver = driver(&provider, protocol, model);
            for value in [Value::Null, json!({"unknown": true}), json!("unrecognized")] {
                let mut input = request();
                input
                    .parameters
                    .additional
                    .insert("reasoning_effort".into(), value.clone());
                if supports_effort && !value.is_null() {
                    assert!(matches!(
                        driver.validate_request(&input),
                        Err(InferenceError::InvalidRequest(
                            "Unsupported reasoning effort"
                        ))
                    ));
                    assert!(matches!(
                        driver.stream(input).next().await,
                        Some(Err(InferenceError::InvalidRequest(
                            "Unsupported reasoning effort"
                        )))
                    ));
                } else {
                    driver.validate_request(&input).unwrap();
                    assert!(matches!(
                        driver.stream(input).next().await,
                        Some(Err(InferenceError::Provider(_)))
                    ));
                    let sent = provider.requests.try_recv().unwrap();
                    assert_eq!(sent.path, path);
                    assert_eq!(sent.body["model"], model);
                    assert!(sent.body.get("reasoning").is_none());
                    assert!(sent.body.get("reasoning_effort").is_none());
                }
                assert!(provider.requests.try_recv().is_err());
            }
        }
    }
}

#[tokio::test]
async fn groq_responses_retry_reuses_tool_call_but_not_provider_item_ids() {
    let responses = RigProtocol::for_provider("openai_compatible", Some("groq")).unwrap();
    let model = "openai/gpt-oss-20b";
    let fixture = |arguments: &str| {
        let items = [
            json!({"type":"reasoning","id":"rs_synthetic","encrypted_content":"synthetic-private-state","summary":[]}),
            json!({"type":"function_call","id":"fc_synthetic","call_id":"call_synthetic_retry",
                "status":"completed","name":"final_result","arguments":arguments}),
        ];
        event_stream(vec![
            json!({"type":"response.output_item.done","output_index":0,"item":items[0]}),
            json!({"type":"response.output_item.done","output_index":1,"item":items[1]}),
            json!({"type":"response.completed","response":{
                "id":"resp_synthetic","object":"response","model":model,
                "status":"completed","output":items,
                "usage":{"input_tokens":11,"output_tokens":4,"total_tokens":15}
            }}),
        ])
    };
    let provider = sse_provider(fixture(r#"{"decision":"true"}"#)).await;
    let initial = driver(&provider, responses, model);
    let mut input = request();
    input.output = Output::Registered {
        spec: StructuredOutputSpec::specification(
            "galaris.process.binary-answer/v1",
            StructuredMode::Tool,
            serde_json::Map::new(),
        )
        .unwrap(),
    };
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
        panic!("Expected an invalid structured result with a retry.");
    };
    let retry = serde_json::to_value(retry).unwrap();
    let retry_json = retry.to_string();
    assert!(retry_json.contains("fc_synthetic"), "{retry_json}");
    assert!(retry_json.contains("rs_synthetic"), "{retry_json}");
    serde_json::from_value::<ValidationRetry>(retry)
        .unwrap()
        .apply_to(&mut input);

    let mut provider = sse_provider(fixture(r#"{"decision":true}"#)).await;
    let corrected = driver(&provider, responses, model);
    let result = InferenceFacade::run(&corrected, input).await;
    assert!(result.success);
    assert_eq!(result.structured_output, Some(json!({"decision":true})));
    let request = provider.requests.try_recv().unwrap();
    let input = request.body["input"].as_array().unwrap();
    assert!(input.iter().all(|item| item["type"] != "reasoning"));
    let tool = input
        .iter()
        .find(|item| item["type"] == "function_call")
        .unwrap();
    assert_eq!(tool["name"], "final_result");
    assert_ne!(tool["id"], "fc_synthetic");
    assert_eq!(tool["call_id"], "call_synthetic_retry");
    let feedback = input
        .iter()
        .find(|item| item["type"] == "function_call_output")
        .unwrap();
    assert_eq!(feedback["call_id"], "call_synthetic_retry");
    assert!(feedback["output"].as_str().unwrap().contains("/decision"));
}

#[tokio::test]
async fn huggingface_responses_passes_explicit_reasoning_to_the_selected_upstream() {
    let responses = RigProtocol::for_provider("openai_compatible", Some("huggingface")).unwrap();
    let cases = [
        None,
        Some("none"),
        Some("low"),
        Some("medium"),
        Some("high"),
        Some("xhigh"),
        Some("max"),
    ];
    let mut provider = mock_provider(StatusCode::BAD_REQUEST, HeaderMap::new(), "{}".into()).await;
    for model in [
        "deepseek-ai/DeepSeek-V4.1-Flash",
        "deepseek-ai/deepseek-v4-pro",
        "openai/gpt-oss-120b:groq",
    ] {
        let driver = driver(&provider, responses, model);
        for requested in cases {
            let mut input = request();
            input.parameters.temperature = Some(0.0);
            if let Some(requested) = requested {
                input
                    .parameters
                    .additional
                    .insert("reasoning_effort".into(), json!(requested));
            }
            driver.validate_request(&input).unwrap();
            let events = driver.stream(input).collect::<Vec<_>>().await;
            assert!(matches!(
                events.as_slice(),
                [Err(InferenceError::Provider(_))]
            ));
            let sent = provider.requests.try_recv().unwrap();
            assert_eq!(sent.path, "/v1/responses");
            assert_eq!(sent.body["model"], model);
            assert_eq!(sent.body["temperature"], 0.0);
            assert_eq!(sent.body["max_output_tokens"], 64);
            assert_eq!(
                sent.body
                    .pointer("/reasoning/effort")
                    .and_then(Value::as_str),
                requested
            );
            assert_eq!(sent.body.get("reasoning").is_some(), requested.is_some());
            assert!(sent.body.get("reasoning_effort").is_none());
            assert!(provider.requests.try_recv().is_err());
        }
    }
}

#[tokio::test]
async fn fireworks_responses_keeps_reasoning_and_disables_provider_storage() {
    let responses = RigProtocol::for_provider("openai_compatible", Some("fireworks")).unwrap();
    let cases = [
        (None, None),
        (Some("none"), Some("none")),
        (Some("low"), Some("low")),
        (Some("medium"), Some("medium")),
        (Some("high"), Some("high")),
        (Some("xhigh"), Some("max")),
        (Some("max"), Some("max")),
    ];
    let answer = "Suite synthétique.";
    for model in [
        "accounts/fireworks/models/qwen3-235b-a22b",
        "accounts/fireworks/models/gpt-oss-120b",
    ] {
        let item = json!({"type":"message","id":"msg_synthetic","role":"assistant",
            "status":"completed","content":[{"type":"output_text","text":answer,"annotations":[]}]
        });
        let fixture = event_stream(vec![
            json!({"type":"response.output_item.added","output_index":0,"item":{
                "type":"message","id":"msg_synthetic","role":"assistant","content":[]
            }}),
            json!({"type":"response.output_text.delta","output_index":0,"content_index":0,"delta":answer}),
            json!({"type":"response.output_item.done","output_index":0,"item":item}),
            json!({"type":"response.completed","response":{
                "id":"resp_synthetic","object":"response","model":model,
                "status":"completed","output":[item],
                "usage":{"input_tokens":11,"output_tokens":5,"total_tokens":16}
            }}),
        ]);
        let mut provider = sse_provider(fixture).await;
        provider.base_url = provider.base_url.replacen("/v1", "/inference/v1", 1);
        let driver = driver(&provider, responses, model);
        for (requested, expected) in cases {
            let mut input = request();
            input.parameters.temperature = Some(0.0);
            if let Some(requested) = requested {
                input
                    .parameters
                    .additional
                    .insert("reasoning_effort".into(), json!(requested));
            }
            driver.validate_request(&input).unwrap();
            let events = driver
                .stream(input)
                .map(Result::unwrap)
                .collect::<Vec<_>>()
                .await;
            let Some(DriverEvent::Completed(result)) = events.last() else {
                panic!("missing Fireworks result");
            };
            assert_eq!(result.text, answer);
            assert_eq!(result.usage.output_tokens, 5);
            let sent = provider.requests.try_recv().unwrap();
            assert_eq!(sent.path, "/inference/v1/responses");
            assert_eq!(sent.body["model"], model);
            assert_eq!(sent.body["temperature"], 0.0);
            assert_eq!(sent.body["max_output_tokens"], 64);
            assert_eq!(sent.body["store"], false);
            assert_eq!(
                sent.body
                    .pointer("/reasoning/effort")
                    .and_then(Value::as_str),
                expected
            );
            assert_eq!(sent.body.get("reasoning").is_some(), expected.is_some());
            assert!(sent.body.get("reasoning_effort").is_none());
            assert!(provider.requests.try_recv().is_err());
        }
    }
}

#[tokio::test]
async fn gemini_25_flash_chat_keeps_the_profile_reasoning_effort() {
    let chat = RigProtocol::for_provider("openai_compatible", Some("gemini")).unwrap();
    let cases = [
        (None, None),
        (Some("none"), Some("none")),
        (Some("low"), Some("low")),
        (Some("medium"), Some("medium")),
        (Some("high"), Some("high")),
        (Some("xhigh"), Some("high")),
        (Some("max"), Some("high")),
    ];
    let mut provider = mock_provider(StatusCode::BAD_REQUEST, HeaderMap::new(), "{}".into()).await;
    provider.base_url = provider.base_url.replacen("/v1", "/v1beta/openai", 1);
    let driver = driver(&provider, chat, "gemini-2.5-flash");
    for (requested, expected) in cases {
        let mut input = request();
        input.parameters.temperature = Some(0.0);
        if let Some(requested) = requested {
            input
                .parameters
                .additional
                .insert("reasoning_effort".into(), json!(requested));
        }
        driver.validate_request(&input).unwrap();
        let events = driver.stream(input).collect::<Vec<_>>().await;
        assert!(matches!(
            events.as_slice(),
            [Err(InferenceError::Provider(_))]
        ));
        let sent = provider.requests.try_recv().unwrap();
        assert_eq!(sent.path, "/v1beta/openai/chat/completions");
        assert_eq!(sent.body["model"], "gemini-2.5-flash");
        assert_eq!(sent.body["temperature"], 0.0);
        assert_eq!(sent.body["max_tokens"], 64);
        let roles = sent.body["messages"]
            .as_array()
            .unwrap()
            .iter()
            .map(|message| message["role"].as_str().unwrap())
            .collect::<Vec<_>>();
        assert_eq!(roles, ["system", "user", "assistant", "user"]);
        assert_eq!(
            sent.body.get("reasoning_effort").and_then(Value::as_str),
            expected
        );
        assert!(sent.body.get("reasoning").is_none());
        assert!(provider.requests.try_recv().is_err());
    }
}

#[tokio::test]
async fn deepseek_v4_disables_reasoning_in_the_selected_protocol() {
    let responses = RigProtocol::for_provider("openai_compatible", Some("deepseek")).unwrap();
    let chat = RigProtocol::Compatible {
        dialect: &wire::DEEPSEEK,
        responses: false,
    };
    let cases = [
        (
            responses,
            "/v1/responses",
            "reasoning",
            json!({"effort": "none"}),
            "thinking",
        ),
        (
            chat,
            "/v1/chat/completions",
            "thinking",
            json!({"type": "disabled"}),
            "reasoning",
        ),
    ];
    let mut provider = mock_provider(StatusCode::BAD_REQUEST, HeaderMap::new(), "{}".into()).await;
    for (protocol, path, field, expected, other_field) in cases {
        let driver = driver(&provider, protocol, "deepseek-v4-pro");
        let mut input = request();
        input.parameters.temperature = Some(0.0);
        input
            .parameters
            .additional
            .insert("reasoning_effort".into(), json!("none"));
        driver.validate_request(&input).unwrap();
        let events = driver.stream(input).collect::<Vec<_>>().await;
        assert!(matches!(
            events.as_slice(),
            [Err(InferenceError::Provider(_))]
        ));
        let sent = provider.requests.try_recv().unwrap();
        assert_eq!(sent.path, path);
        assert_eq!(sent.body["model"], "deepseek-v4-pro");
        assert_eq!(sent.body["temperature"], 0.0);
        assert_eq!(sent.body[field], expected);
        assert!(sent.body.get(other_field).is_none());
        assert!(sent.body.get("reasoning_effort").is_none());
        assert!(provider.requests.try_recv().is_err(), "{path}");
    }
}

#[tokio::test]
async fn a_redirect_cannot_forward_an_anthropic_credential() {
    let mut foreign_origin = sse_provider(chat_fixture(false)).await;
    let mut headers = HeaderMap::new();
    headers.insert(
        "location",
        format!("{}/capture", foreign_origin.base_url)
            .parse()
            .unwrap(),
    );
    let mut provider = mock_provider(StatusCode::TEMPORARY_REDIRECT, headers, String::new()).await;
    let events = driver(&provider, RigProtocol::Anthropic, "claude-sonnet-4-6")
        .stream(request())
        .collect::<Vec<_>>()
        .await;
    assert!(matches!(
        events.as_slice(),
        [Err(InferenceError::Provider(_))]
    ));
    assert_eq!(
        provider.requests.try_recv().unwrap().headers["x-api-key"],
        "synthetic-key"
    );
    assert!(foreign_origin.requests.try_recv().is_err());
}

#[tokio::test]
async fn cerebras_chat_adapts_parameters_before_admission_and_keeps_stream_usage() {
    let rows = [
        ("gpt-oss-120b", "xhigh", Some("high")),
        ("zai-glm-4.7", "none", Some("none")),
        ("zai-glm-4.7", "high", None),
        ("unmapped-synthetic", "high", None),
    ];
    let mut provider = sse_provider(chat_fixture(false)).await;
    let protocol = RigProtocol::for_provider("openai_compatible", Some("cerebras")).unwrap();
    for (model, effort, expected) in rows {
        let driver = driver(&provider, protocol, model);
        let mut input = request();
        input.parameters.temperature = Some(0.7);
        input.parameters.top_p = Some(0.9);
        input.parameters.additional.extend([
            ("reasoning_effort".into(), json!(effort)),
            ("seed".into(), json!(51)),
            ("user".into(), json!("synthetic-user")),
            ("logit_bias".into(), json!({"1": 4})),
        ]);
        driver.validate_request(&input).unwrap();
        let events = driver.stream(input).collect::<Vec<_>>().await;
        let sent = provider.requests.try_recv().unwrap();
        assert_eq!(sent.path, "/v1/chat/completions");
        assert_eq!(sent.headers["authorization"], "Bearer synthetic-key");
        assert_eq!(sent.body["model"], model);
        assert_eq!(sent.body["temperature"], 0.7);
        assert_eq!(sent.body["top_p"], 0.9);
        assert_eq!(sent.body["seed"], 51);
        assert_eq!(sent.body["max_tokens"], 64);
        assert!(sent.body.get("user").is_none());
        assert!(sent.body.get("logit_bias").is_none());
        assert_eq!(
            sent.body.get("reasoning_effort").and_then(Value::as_str),
            expected
        );
        assert!(events.iter().any(|event| matches!(event, Ok(DriverEvent::Message(message)) if message.content == "Réponse.")));
        let Some(Ok(DriverEvent::Completed(result))) = events.last() else {
            panic!("missing Cerebras result for {model}");
        };
        assert_eq!(result.finish_reason.as_deref(), Some("stop"));
        assert_eq!(result.usage.input_tokens, 12);
        assert_eq!(result.usage.output_tokens, 4);
        assert!(provider.requests.try_recv().is_err());
    }
}

#[tokio::test]
async fn registered_text_catalogs_keep_the_configured_path_and_protocol() {
    let rows = [
        ("anthropic-api", "/v1", "/v1/messages"),
        ("openai-api", "/v1", "/v1/responses"),
        ("cerebras", "/v1", "/v1/chat/completions"),
        (
            "cohere",
            "/compatibility/v1",
            "/compatibility/v1/chat/completions",
        ),
        ("deepseek", "/v1", "/v1/responses"),
        ("fireworks", "/inference/v1", "/inference/v1/responses"),
        (
            "gemini",
            "/v1beta/openai",
            "/v1beta/openai/chat/completions",
        ),
        ("groq", "/openai/v1", "/openai/v1/responses"),
        ("huggingface", "/v1", "/v1/responses"),
        ("mammouth", "", "/v1/responses"),
        ("mistral", "/v1", "/v1/chat/completions"),
        ("nvidia", "/v1", "/v1/responses"),
        ("openrouter", "/api/v1", "/api/v1/responses"),
        ("perplexity", "", "/v1/responses"),
        ("together", "/v1", "/v1/chat/completions"),
        ("xai", "/v1", "/v1/responses"),
    ];
    let mut provider = mock_provider(StatusCode::NOT_FOUND, HeaderMap::new(), "{}".into()).await;
    let host = provider.base_url.strip_suffix("/v1").unwrap().to_owned();
    for (catalog, configured_path, expected_path) in rows {
        let protocol = RigProtocol::for_provider("openai_compatible", Some(catalog)).unwrap();
        let driver = RigDriver::new(RigProviderSettings {
            protocol,
            base_url: format!("{host}{configured_path}/"),
            api_key: "synthetic-key".into(),
            model: "synthetic-model".into(),
        })
        .unwrap();
        let events = driver.stream(request()).collect::<Vec<_>>().await;
        assert!(
            matches!(events.as_slice(), [Err(InferenceError::Provider(_))]),
            "{catalog}"
        );
        let received = provider.requests.try_recv().unwrap();
        assert_eq!(received.path, expected_path, "{catalog}");
        assert_eq!(received.body["model"], "synthetic-model", "{catalog}");
        assert!(provider.requests.try_recv().is_err(), "{catalog}");
    }

    for (code, provider_type) in [
        ("openai-chatgpt", "openai_chatgpt"),
        ("azure-speech", "azure_speech"),
        ("byteplus", "byteplus"),
        ("elevenlabs", "elevenlabs"),
        ("google-cloud-tts", "google_cloud_tts"),
        ("sunoapi", "sunoapi"),
    ] {
        assert!(
            matches!(
                RigProtocol::for_provider(provider_type, Some(code)),
                Err(InferenceError::Unavailable(_))
            ),
            "{code}"
        );
    }
}
