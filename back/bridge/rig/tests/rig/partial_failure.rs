use crate::app::inference::rig::{ModelDriver, PhysicalCall};
use super::*;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};

const FRAGMENT: &str = "Synthetic partial text";

fn chat(usage: Value, error: Value) -> String {
    let mut frames = chat_frames(usage);
    frames.push(json!({"error":error}));
    chat_stream(frames)
}

fn chat_stream(frames: Vec<Value>) -> String {
    frames
        .into_iter()
        .map(|frame| format!("data: {frame}\n\n"))
        .collect()
}

fn chat_frames(usage: Value) -> Vec<Value> {
    vec![
        json!({"id":"synthetic", "object":"chat.completion.chunk", "created":1, "model":"gpt-4.1",
             "choices":[{"index":0,"delta":{"role":"assistant","content":FRAGMENT},"finish_reason":null}]}),
        json!({"id":"synthetic", "object":"chat.completion.chunk", "created":1, "model":"gpt-4.1",
             "choices":[], "usage":usage}),
    ]
}

fn responses() -> String {
    event_stream(vec![
        json!({"type":"response.created", "sequence_number":0, "response":{
            "id":"resp-fixture", "object":"response", "created_at":1, "model":"gpt-4.1",
            "status":"in_progress", "output":[]}}),
        json!({"type":"response.output_item.added", "sequence_number":1, "output_index":0,
            "item":{"id":"msg-fixture", "type":"message", "role":"assistant",
                     "status":"in_progress", "content":[]}}),
        json!({"type":"response.content_part.added", "sequence_number":2, "item_id":"msg-fixture",
            "output_index":0, "content_index":0, "part":{"type":"output_text", "text":"", "annotations":[]}}),
        json!({"type":"response.output_text.delta", "sequence_number":3, "item_id":"msg-fixture",
            "output_index":0, "content_index":0, "delta":FRAGMENT}),
        json!({"type":"response.in_progress", "sequence_number":4, "response":{
            "id":"resp-fixture", "object":"response", "created_at":1, "model":"gpt-4.1",
            "status":"in_progress", "output":[], "usage":{"input_tokens":8, "output_tokens":2,
            "input_tokens_details":{"cached_tokens":1}, "output_tokens_details":{"reasoning_tokens":1}}}}),
        json!({"type":"error", "sequence_number":5, "code":"overloaded_error",
            "message":"Synthetic unavailable", "param":null}),
    ])
}

fn anthropic() -> String {
    event_stream(vec![
        json!({"type":"message_start", "message":{"id":"msg-fixture", "type":"message",
            "role":"assistant", "content":[], "model":"claude-sonnet-4-6", "stop_reason":null,
            "stop_sequence":null, "usage":{"input_tokens":8, "output_tokens":0,
            "cache_read_input_tokens":3,"cache_creation_input_tokens":2}}}),
        json!({"type":"content_block_start", "index":0, "content_block":{"type":"text", "text":""}}),
        json!({"type":"content_block_delta", "index":0, "delta":{"type":"text_delta", "text":FRAGMENT}}),
        json!({"type":"content_block_stop", "index":0}),
        json!({"type":"message_delta", "delta":{"stop_reason":null, "stop_sequence":null},
            "usage":{"output_tokens":2}}),
        json!({"type":"error", "error":{"type":"overloaded_error", "message":"Synthetic unavailable"}}),
    ])
}

#[tokio::test]
async fn physical_partial_failure_keeps_scoped_text_and_usage_from_the_provider() {
    let openrouter = RigProtocol::Compatible {
        dialect: &wire::OPENROUTER,
        responses: false,
    };
    for (protocol, fixture, model, input, cache_read, cache_write, reasoning, cost) in [
        (
            openrouter,
            chat(
                json!({"prompt_tokens":8,"completion_tokens":2,"total_tokens":10,"prompt_tokens_details":{"cached_tokens":1},"cost":0.01}),
                json!({"code":"overloaded_error", "message":"Synthetic unavailable"}),
            ),
            "synthetic/openrouter",
            8,
            1,
            0,
            0,
            Some(0.01),
        ),
        (
            RigProtocol::OpenAiResponses,
            responses(),
            "gpt-4.1",
            8,
            1,
            0,
            1,
            None,
        ),
        (
            RigProtocol::Anthropic,
            anthropic(),
            "claude-sonnet-4-6",
            13,
            3,
            2,
            0,
            None,
        ),
    ] {
        let provider = sse_provider(fixture).await;
        let model = driver(&provider, protocol, model);
        let call_id = Uuid::new_v4();
        let transport = model.physical_call_for(call_id);
        let events = transport.stream(request()).collect::<Vec<_>>().await;
        let text = events
            .iter()
            .find_map(|event| match event {
                Ok(DriverEvent::Message(message)) if message.content == FRAGMENT => Some(message),
                _ => None,
            })
            .expect("physical provider fragment");
        assert_eq!(
            text.stream_id.as_deref(),
            Some(format!("{call_id}:0").as_str())
        );
        assert!(matches!(
            events.last(),
            Some(Err(InferenceError::Provider(_)))
        ));
        assert_eq!(transport.chat_fallback_status(), None);
        assert_eq!(transport.eligible_profile_failure(), None);
        assert!(!transport.codex_auth_rejected());

        let evidence = transport.partial_failure().unwrap();
        assert!(evidence.only_text, "{protocol:?}");
        assert_eq!(
            evidence.profile_reason,
            Some(ProfileFallbackReason::StreamOverload)
        );
        let usage = evidence.usage.unwrap();
        assert_eq!(usage.input_tokens, input);
        assert_eq!(usage.output_tokens, 2);
        assert_eq!(usage.cache_read_tokens, cache_read);
        assert_eq!(usage.cache_write_tokens, cache_write);
        assert_eq!(usage.reasoning_tokens, reasoning);
        assert_eq!(usage.token_quality, UsageQuality::Exact);
        assert_eq!(usage.cost, cost.unwrap_or_default());
        assert_eq!(
            usage.cost_quality,
            if cost.is_some() {
                UsageQuality::Exact
            } else {
                UsageQuality::Unknown
            }
        );
    }
}

#[tokio::test]
async fn physical_partial_failure_does_not_confuse_body_status_with_transport_evidence() {
    for error in [
        json!({"status":401,"code":"401","message":"Typed status is not an HTTP reply"}),
        json!({"status":503,"code":"503","message":"The synthetic servers are currently overloaded"}),
    ] {
        let provider = sse_provider(chat(
            json!({"prompt_tokens":0,"arbitrary_charge":123}),
            error,
        ))
        .await;
        let model = driver(&provider, RigProtocol::OpenAiChat, "gpt-4.1");
        let transport = model.physical_call_for(Uuid::new_v4());
        let events = transport.stream(request()).collect::<Vec<_>>().await;
        assert!(matches!(events.last(), Some(Err(_))));
        let evidence = transport.partial_failure().unwrap();
        assert_eq!(evidence.profile_reason, None);
        assert_eq!(transport.eligible_profile_failure(), None);
        assert_eq!(transport.chat_fallback_status(), None);
        assert!(!transport.codex_auth_rejected());
        let usage = evidence.usage.unwrap();
        assert_eq!(usage.input_tokens, 0);
        assert_eq!(usage.token_quality, UsageQuality::Partial);
        assert_eq!(usage.cost_quality, UsageQuality::Unknown);
    }
}

#[tokio::test]
async fn physical_partial_failure_distinguishes_an_interrupted_http_body() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base_url = format!("http://{}/v1", listener.local_addr().unwrap());
    let (observed, visible) = tokio::sync::oneshot::channel::<()>();
    let server = tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.unwrap();
        let mut reader = BufReader::new(&mut socket);
        let mut content_length = 0;
        loop {
            let mut line = String::new();
            reader.read_line(&mut line).await.unwrap();
            if line == "\r\n" || line.is_empty() {
                break;
            }
            if let Some(value) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                content_length = value.trim().parse().unwrap();
            }
        }
        reader
            .read_exact(&mut vec![0; content_length])
            .await
            .unwrap();
        let body = chat_stream(chat_frames(
            json!({"prompt_tokens":8,"completion_tokens":2}),
        ));
        let reply = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\n\r\n{body}",
            body.len() + 40,
        );
        socket.write_all(reply.as_bytes()).await.unwrap();
        visible.await.unwrap();
        socket.shutdown().await.unwrap();
    });
    let model = RigDriver::new(RigProviderSettings {
        protocol: RigProtocol::OpenAiChat,
        base_url,
        api_key: "synthetic-only-provider-key".to_owned(),
        model: "gpt-4.1".to_owned(),
    })
    .unwrap();
    let transport = model.physical_call_for(Uuid::new_v4());
    let mut events = transport.stream(request());
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        assert!(
            matches!(events.next().await, Some(Ok(DriverEvent::Message(message)))
            if message.content == FRAGMENT)
        );
        observed.send(()).unwrap();
        assert!(matches!(events.next().await, Some(Err(_))));
        assert!(events.next().await.is_none());
        server.await.unwrap();
    })
    .await
    .unwrap();
    let evidence = transport.partial_failure().unwrap();
    assert_eq!(
        evidence.profile_reason,
        Some(ProfileFallbackReason::StreamTransport)
    );
    assert_eq!(transport.eligible_profile_failure(), None);
    let usage = evidence.usage.unwrap();
    assert_eq!((usage.input_tokens, usage.output_tokens), (8, 2));
}
