use std::{fs, os::unix::fs::PermissionsExt};

use futures_util::StreamExt;

use super::*;
use crate::app::harness::contracts::{
    AIMessage, MessageType, ModelParameters, PromptMessage, PromptRole,
};

mod image;
mod interrupt;

const SCOPED_CREDENTIAL: &str = "galaris-deep-v1.synthetic-runtime-credential";
const WIRE_MODEL: &str = "claude-sonnet-4-6";

fn scratch() -> Workspace {
    let base =
        std::env::var_os("TMPDIR").expect("container tests require an explicit scratch path");
    let path = PathBuf::from(base).join(format!("galaris-claude-test-{}", Uuid::new_v4()));
    DirBuilder::new().mode(0o700).create(&path).unwrap();
    Workspace(path)
}

fn request() -> InferenceRequest {
    InferenceRequest {
        run_id: Uuid::new_v4(),
        llm_id: 17,
        origin: InferenceOrigin::Deep {
            session_id: Uuid::new_v4(),
            submission_id: Uuid::new_v4(),
        },
        prompt: "Synthetic current question".into(),
        system_prompt: "Synthetic private instructions".into(),
        history: vec![PromptMessage {
            role: PromptRole::Assistant,
            content: "Synthetic earlier reply".into(),
        }],
        parameters: ModelParameters::default(),
        output: Output::Text,
        purpose: "conversation_text".into(),
        deadline_seconds: None,
    }
}

fn driver(root: &Path, binary: PathBuf, request: &InferenceRequest, url: &str) -> ClaudeDriver {
    ClaudeDriver::new(
        ClaudeConfig::new(
            binary,
            root.to_owned(),
            Url::parse(url).unwrap(),
            WIRE_MODEL.into(),
            ClaudeGrant::new(request.run_id, request.llm_id, SCOPED_CREDENTIAL.into()),
        )
        .unwrap(),
    )
}

fn executable(root: &Path, body: &str) -> PathBuf {
    let script = root.join("claude-fixture");
    let wire = r#"#!/bin/sh
set -eu
[ "$ANTHROPIC_API_KEY" = "galaris-deep-v1.synthetic-runtime-credential" ]
[ "$HOME" = "$CLAUDE_CONFIG_DIR" ] && [ "$HOME" = "$TMPDIR" ]
[ "$ENABLE_TOOL_SEARCH" = "false" ] && [ "$CLAUDE_CODE_DISABLE_AUTO_MEMORY" = "1" ]
[ -z "${ENCRYPTION_MASTER_KEY-}" ] && [ -z "${POSTGRES_PASSWORD-}" ]
[ "$(stat -c '%a' "$PWD/system-prompt.md")" = 600 ]
[ "$(cat "$PWD/system-prompt.md")" = 'Synthetic private instructions' ]
IFS= read -r init
case "$init" in
    *galaris-initialize*) ;;
    *) exit 91 ;;
esac
printf '%s\n' '{"type":"control_response","response":{"request_id":"galaris-initialize","subtype":"success"}}'
IFS= read -r prompt
case "$prompt" in *'"client_composed":true'*) ;; *) exit 92 ;; esac
case "$prompt" in *'Synthetic earlier reply'*'Synthetic current question'*) ;; *) exit 92 ;; esac
"#;
    fs::write(&script, format!("{wire}{body}\n")).unwrap();
    fs::set_permissions(&script, fs::Permissions::from_mode(0o700)).unwrap();
    script
}

fn message(event: Result<DriverEvent, InferenceError>) -> AIMessage {
    let Ok(DriverEvent::Message(message)) = event else {
        panic!("expected Claude Agent message");
    };
    message
}

#[test]
fn rejects_gateway_with_credentials_or_non_loopback_authority() {
    for url in [
        "https://127.0.0.1/v1",
        "http://127.0.0.2/v1",
        "http://127.0.0.1.external.invalid/v1",
        "http://user:secret@127.0.0.1/v1",
        "http://127.0.0.1/v1?unsafe=true",
        "http://127.0.0.1/v1#unsafe",
    ] {
        assert!(
            ClaudeConfig::new(
                "/usr/bin/claude".into(),
                "/run/galaris-claude/workspaces".into(),
                Url::parse(url).unwrap(),
                WIRE_MODEL.into(),
                ClaudeGrant::new(Uuid::new_v4(), 17, SCOPED_CREDENTIAL.into()),
            )
            .is_err()
        );
    }
}

#[tokio::test]
async fn refuses_round_credentials_and_a_grant_from_another_run() {
    let root = scratch();
    let mut request = request();
    let driver = driver(
        &root.0,
        root.0.join("does-not-exist"),
        &request,
        "http://127.0.0.1:12345",
    );
    request.origin = InferenceOrigin::Conversation {
        round_id: Uuid::new_v4(),
    };
    assert!(matches!(
        driver.stream(request.clone()).next().await,
        Some(Err(InferenceError::Forbidden))
    ));
    request.origin = InferenceOrigin::Deep {
        session_id: Uuid::new_v4(),
        submission_id: Uuid::new_v4(),
    };
    request.run_id = Uuid::new_v4();
    assert!(matches!(
        driver.stream(request).next().await,
        Some(Err(InferenceError::Forbidden))
    ));
}

#[tokio::test]
async fn stream_matches_claude_text_blocks_and_keeps_authoritative_result() {
    let request = request();
    let root = scratch();
    let script = executable(
        &root.0,
        r#"
printf '%s\n' '{"type":"control_request","request_id":"fixture","request":{"subtype":"can_use_tool","tool_name":"Write"}}'
IFS= read -r refused
case "$refused" in
    *'"subtype":"error"'*) ;;
    *) exit 93 ;;
esac
printf '%s\n' \
  '{"type":"stream_event","event":{"type":"message_start"}}' \
  '{"type":"stream_event","event":{"type":"content_block_delta","index":0,"delta":{"type":"thinking_delta","thinking":"First "}}}' \
  '{"type":"stream_event","event":{"type":"content_block_delta","index":0,"delta":{"type":"thinking_delta","thinking":"step"}}}' \
  '{"type":"stream_event","event":{"type":"content_block_stop","index":0}}' \
  '{"type":"stream_event","event":{"type":"content_block_delta","index":1,"delta":{"type":"text_delta","text":"Provisional "}}}' \
  '{"type":"stream_event","event":{"type":"content_block_delta","index":1,"delta":{"type":"text_delta","text":"answer"}}}' \
  '{"type":"stream_event","event":{"type":"message_delta","delta":{"stop_reason":"end_turn"}}}' \
  '{"type":"result","subtype":"success","is_error":false,"result":"Confirmed answer","num_turns":1,"usage":{"input_tokens":11,"output_tokens":4,"cache_read_input_tokens":3,"cache_creation_input_tokens":2}}' \
  '{"type":"stream_event","event":{"type":"content_block_delta","index":1,"delta":{"type":"text_delta","text":"late"}}}'
"#,
    );
    let driver = driver(&root.0, script, &request, "http://127.0.0.1:12345");
    let mut stream = driver.stream(request);
    let thinking = message(stream.next().await.unwrap());
    assert_eq!(thinking.tool_name.as_deref(), Some("thinking"));
    assert_eq!(thinking.content, "First step");
    let first = message(stream.next().await.unwrap());
    let second = message(stream.next().await.unwrap());
    assert_eq!(first.message_type, MessageType::Text);
    assert_eq!(first.stream_id, second.stream_id);
    assert_ne!(thinking.stream_id, first.stream_id);
    assert_eq!(
        format!("{}{}", first.content, second.content),
        "Provisional answer"
    );
    let Some(Ok(DriverEvent::Completed(result))) = stream.next().await else {
        panic!("expected a terminal Claude Agent response");
    };
    assert_eq!(result.text, "Confirmed answer");
    assert_eq!(result.finish_reason.as_deref(), Some("end_turn"));
    assert_eq!(result.usage.input_tokens, 16);
    assert_eq!(result.usage.output_tokens, 4);
    assert_eq!(result.usage.cache_read_tokens, 3);
    assert_eq!(result.usage.cache_write_tokens, 2);
    assert!(stream.next().await.is_none());
    assert_eq!(fs::read_dir(&root.0).unwrap().count(), 1);
}

#[tokio::test]
async fn process_failure_never_exports_cli_output_or_a_success_result() {
    let root = scratch();
    let request = request();
    let script = executable(
        &root.0,
        r#"
printf '%s\n' "$ANTHROPIC_API_KEY" >&2
printf '%s\n' "$ANTHROPIC_API_KEY"
exit 19
"#,
    );
    let driver = driver(&root.0, script, &request, "http://127.0.0.1:12345");
    let mut stream = driver.stream(request);
    let Some(Err(error)) = stream.next().await else {
        panic!("expected a protocol error for the missing result");
    };
    assert!(matches!(error, InferenceError::Protocol(_)));
    assert!(!error.to_string().contains(SCOPED_CREDENTIAL));
    assert!(stream.next().await.is_none());
    assert_eq!(fs::read_dir(&root.0).unwrap().count(), 1);
}

#[tokio::test]
async fn rejects_an_unadmitted_tool_block_before_a_reported_success() {
    let root = scratch();
    let request = request();
    let script = executable(
        &root.0,
        r#"
printf '%s\n' \
  '{"type":"stream_event","event":{"type":"content_block_start","index":0,"content_block":{"type":"tool_use","name":"Write"}}}' \
  '{"type":"result","subtype":"success","is_error":false,"result":"False completion"}'
"#,
    );
    let driver = driver(&root.0, script, &request, "http://127.0.0.1:12345");
    let mut stream = driver.stream(request);
    let Some(Err(error)) = stream.next().await else {
        panic!("expected an unadmitted tool call error");
    };
    assert!(matches!(error, InferenceError::Protocol(_)));
    assert!(stream.next().await.is_none());
}

#[tokio::test]
async fn dropping_a_running_turn_terminates_its_process_group_and_workspace() {
    let root = scratch();
    let request = request();
    let script = executable(
        &root.0,
        r#"
sleep 60 &
printf '%s %s\n' "$$" "$!" > process-ids
printf '%s\n' '{"type":"stream_event","event":{"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"Still running"}}}'
wait
"#,
    );
    let driver = driver(&root.0, script, &request, "http://127.0.0.1:12345");
    let mut stream = driver.stream(request);
    assert_eq!(
        message(stream.next().await.unwrap()).content,
        "Still running"
    );
    let process_ids = fs::read_dir(&root.0)
        .unwrap()
        .map(Result::unwrap)
        .find_map(|entry| fs::read_to_string(entry.path().join("process-ids")).ok())
        .unwrap();
    let statuses = process_ids
        .split_whitespace()
        .map(|pid| format!("/proc/{pid}/status"))
        .collect::<Vec<_>>();
    assert_eq!(statuses.len(), 2);
    assert!(statuses.iter().all(|status| Path::new(status).exists()));
    drop(stream);
    timeout(Duration::from_secs(3), async {
        loop {
            let running = statuses.iter().any(|status| {
                fs::read_to_string(status)
                    .is_ok_and(|data| !data.contains("State:\tZ") && !data.contains("State:\tX"))
            });
            if !running {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("Claude fixture process group should stop with the consumer");
    assert_eq!(fs::read_dir(&root.0).unwrap().count(), 1);
}

#[tokio::test]
async fn a_frame_larger_than_one_mebibyte_is_refused_before_deserialization() {
    let mut bytes = vec![b' '; 1024 * 1024 + 1];
    bytes[0] = b'{';
    let mut output = FrameReader::new(BufReader::with_capacity(2 * 1024, bytes.as_slice()));
    assert!(matches!(
        output.read().await,
        Err(InferenceError::Protocol(_))
    ));
}

#[tokio::test]
#[ignore = "requires the pinned Claude Agent SDK bundled executable"]
async fn official_cli_streams_a_turn_through_a_loopback_provider() {
    use axum::{Json, Router, extract::State, http::HeaderMap, routing::post};
    use std::sync::Mutex;

    #[derive(Default)]
    struct Probe {
        streamed_requests: Mutex<Vec<Value>>,
        unauthorized: std::sync::atomic::AtomicBool,
    }

    let state = Arc::new(Probe::default());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let gateway = format!("http://{}", listener.local_addr().unwrap());
    let app = Router::new()
        .route("/v1/messages/count_tokens", post(|| async { Json(json!({"input_tokens":11})) }))
        .route(
            "/v1/messages",
            post(
                |State(state): State<Arc<Probe>>, headers: HeaderMap, Json(request): Json<Value>| async move {
                    if headers.get("x-api-key").and_then(|value| value.to_str().ok()) != Some(SCOPED_CREDENTIAL) {
                        state.unauthorized.store(true, std::sync::atomic::Ordering::Relaxed);
                    }
                    let mut completion = json!({
                        "type": "message",
                        "id": "msg_synthetic",
                        "role": "assistant",
                        "model": WIRE_MODEL,
                        "content":[{"type":"text","text":"Qualified Rust turn"}],
                        "usage":{"input_tokens":11,"output_tokens":4},
                        "stop_reason":"end_turn",
                        "stop_sequence":null
                    });
                    if request["stream"] != true {
                        return (
                            [("content-type", "application/json")],
                            completion.to_string(),
                        );
                    }
                    state.streamed_requests.lock().unwrap().push(request);
                    completion["content"] = json!([]);
                    completion["stop_reason"] = Value::Null;
                    let events = [
                        json!({"type":"message_start","message":completion}),
                        json!({"type":"content_block_start","index":0,"content_block":{"type":"text","text":""}}),
                        json!({"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"Qualified "}}),
                        json!({"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"Rust turn"}}),
                        json!({"type":"content_block_stop","index":0}),
                        json!({"type":"message_delta","delta":{"stop_reason":"end_turn","stop_sequence":null},"usage":{"output_tokens":4}}),
                        json!({"type":"message_stop"}),
                    ];
                    let body: String = events.iter().map(|event| {
                        format!("event: {}\ndata: {event}\n\n", event["type"].as_str().unwrap())
                    }).collect();
                    ([("content-type", "text/event-stream")], body)
                },
            ),
        )
        .with_state(Arc::clone(&state));
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

    let root = scratch();
    let request = request();
    let binary = std::env::var_os("GALARIS_TEST_CLAUDE_CLI").expect("set the bundled CLI path");
    let driver = driver(&root.0, binary.into(), &request, &gateway);
    let events = timeout(
        Duration::from_secs(30),
        driver.stream(request).collect::<Vec<_>>(),
    )
    .await
    .expect("pinned CLI qualification deadline");
    server.abort();
    let mut text = String::new();
    let mut result = None;
    for event in events {
        match event.expect("Claude Agent qualification should finish") {
            DriverEvent::Message(message) => text.push_str(&message.content),
            DriverEvent::Completed(completion) => {
                assert!(result.replace(completion).is_none());
            }
        }
    }
    assert_eq!(text, "Qualified Rust turn");
    let result = result.expect("pinned CLI closed without a terminal result");
    assert_eq!(result.text, text);
    assert_eq!(result.usage.output_tokens, 4);
    assert!(
        !state
            .unauthorized
            .load(std::sync::atomic::Ordering::Relaxed)
    );
    let requests = state.streamed_requests.lock().unwrap();
    assert_eq!(requests.len(), 1);
    let body = &requests[0];
    assert!(body["tools"].as_array().is_none_or(Vec::is_empty));
    assert!(
        body["system"]
            .to_string()
            .contains("Synthetic private instructions")
    );
    let messages = body["messages"].to_string();
    assert!(messages.contains("Synthetic earlier reply"));
    assert!(messages.contains("Synthetic current question"));
}
