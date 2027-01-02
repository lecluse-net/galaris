use std::{fs, os::unix::fs::PermissionsExt, time::Duration};
use tokio::time::timeout;

use futures_util::StreamExt;

use super::*;
use super::execution::WIRE_MODEL;
use crate::app::inference::contracts::{
    AIMessage, MessageType, ModelParameters, PromptMessage, PromptRole,
};

pub(crate) mod model;
use model::{MockModel, Reply};

#[test]
fn session_thinking_arrives_before_block_stop_without_replay() {
    let mut trace = ClaudeTrace::new(
        Uuid::new_v4(),
        tools::Allowed::Work(Default::default()),
        true,
        true,
    );
    for text in ["First ", "step"] {
        let frame = serde_json::json!({"event":{"type":"content_block_delta","index":0,
            "delta":{"type":"thinking_delta","thinking":text}}});
        let delta = trace.partial(&frame).unwrap().unwrap();
        assert_eq!(delta.content, text);
        assert_eq!(delta.stream_complete, Some(false));
    }
    let stop = serde_json::json!({"event":{"type":"content_block_stop","index":0}});
    let end = trace.partial(&stop).unwrap().unwrap();
    assert_eq!(end.stream_complete, Some(true));
    assert!(end.content.is_empty());
    assert_eq!(trace.finish().count(), 0);
}

#[test]
fn large_prompts_and_open_blocks_preserve_all_content() {
    let mut request = request();
    request.system_prompt = "s".repeat(2 * 1024 * 1024 + 1);
    request.history[0].content = "h".repeat(2 * 1024 * 1024 + 1);
    let prompt = user_prompt(&request, None).unwrap();
    let content = prompt["message"]["content"].as_str().unwrap();
    assert!(content.contains(&request.history[0].content));
    assert!(content.ends_with(&request.prompt));
    let text = "a".repeat(1024 * 1024 + 1);
    let frame = json!({"event":{"type":"content_block_delta","index":1,
        "delta":{"type":"thinking_delta","thinking":text}}});
    for streamed in [false, true] {
        let mut trace =
            ClaudeTrace::new(request.run_id, DirectoryReads::NONE.into(), streamed, false);
        let delta = trace.partial(&frame).unwrap();
        let messages: Vec<_> = trace.finish().collect();
        assert_eq!(messages.len(), 1);
        assert_eq!(messages[0].stream_complete, Some(true));
        if streamed {
            assert_eq!(delta.unwrap().content, text);
            assert!(messages[0].content.is_empty());
        } else {
            assert!(delta.is_none());
            assert_eq!(messages[0].content, text);
        }
    }
}

#[test]
fn terminal_text_survives_step_stop_reasons_without_masking_failed_calls() {
    let trace = ClaudeTrace::new(Uuid::new_v4(), DirectoryReads::NONE.into(), false, false);
    for reason in ["tool_use", "pause_turn", "max_tokens"] {
        let mut frame = json!({"type":"result","subtype":"success","is_error":false,
            "result":"Synthetic usable text","stop_reason":reason});
        let result = trace.terminal(&frame).unwrap();
        assert_eq!(result.text, "Synthetic usable text");
        assert_eq!(result.finish_reason.as_deref(), Some(reason));
        frame["result"] = json!("");
        assert!(trace.terminal(&frame).is_err());
        frame["result"] = json!("Synthetic error detail");
        frame["is_error"] = json!(true);
        assert!(matches!(
            trace.terminal(&frame),
            Err(InferenceError::Provider(_))
        ));
        frame["api_error_status"] = json!(403);
        assert!(matches!(trace.terminal(&frame), Err(InferenceError::Provider(message))
            if message.contains("403") && !message.contains("Synthetic")));
        frame["api_error_status"] = json!(429);
        assert!(matches!(trace.terminal(&frame), Err(InferenceError::Unavailable(message))
            if message.contains("429")));
        frame["terminal_reason"] = json!("aborted_streaming");
        assert!(matches!(
            trace.terminal(&frame),
            Err(InferenceError::Cancelled)
        ));
    }
}

mod image;
mod interrupt;

const SCOPED_CREDENTIAL: &str = "galaris-deep-v1.synthetic-runtime-credential";

pub(super) fn scratch() -> Workspace {
    let base =
        std::env::var_os("TMPDIR").expect("container tests require an explicit scratch path");
    let path = PathBuf::from(base).join(format!("galaris-claude-test-{}", Uuid::new_v4()));
    DirBuilder::new().mode(0o700).create(&path).unwrap();
    Workspace(path)
}

#[test]
fn missing_private_workspace_can_be_created_but_shared_roots_are_refused() {
    let root = scratch();
    let parent = root.0.join("private").join("workspaces");
    let workspace = Workspace::new(&parent, "Synthetic system prompt").unwrap();
    assert_eq!(
        fs::read_to_string(workspace.prompt_file()).unwrap(),
        "Synthetic system prompt"
    );
    assert_eq!(
        fs::metadata(&parent).unwrap().permissions().mode() & 0o777,
        0o700
    );
    drop(workspace);
    fs::set_permissions(&parent, fs::Permissions::from_mode(0o755)).unwrap();
    assert!(Workspace::new(&parent, "Synthetic system prompt").is_err());
    let link = root.0.join("link");
    std::os::unix::fs::symlink(&parent, &link).unwrap();
    assert!(!usable_workspace_root(&link));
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
async fn large_frames_are_read_to_completion_but_malformed_json_is_rejected() {
    let expected = json!({"type":"result","result":"x".repeat(1024*1024+1)});
    let complete = format!("{expected}\n{{\"type\":\"next\"}}\n");
    let mut reader = FrameReader::new(BufReader::with_capacity(2 * 1024, complete.as_bytes()));
    assert_eq!(reader.read().await.unwrap(), Some(expected));
    assert_eq!(reader.read().await.unwrap(), Some(json!({"type":"next"})));
    assert_eq!(reader.read().await.unwrap(), None);
    let mut bytes = vec![b' '; 1024 * 1024 + 1];
    bytes[0] = b'{';
    let mut output = FrameReader::new(BufReader::with_capacity(2 * 1024, bytes.as_slice()));
    assert!(matches!(
        output.read().await,
        Err(galaris_app_inference::error::WireError::Protocol(_))
    ));
}

#[tokio::test]
#[ignore = "requires the pinned Claude Agent SDK bundled executable"]
async fn official_cli_streams_a_turn_through_a_loopback_provider() {
    let model = MockModel::start(
        SCOPED_CREDENTIAL,
        vec![Reply::Text(&["Qualified ", "Rust turn"])],
    ).await;
    let root = scratch();
    let request = request();
    let binary = std::env::var_os("GALARIS_TEST_CLAUDE_CLI").expect("set the bundled CLI path");
    let driver = driver(&root.0, binary.into(), &request, model.url.as_str());
    let events = timeout(
        Duration::from_secs(30),
        driver.stream(request).collect::<Vec<_>>(),
    )
    .await
    .expect("pinned CLI qualification deadline");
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
    let requests = model.verify();
    let body = &requests[0];
    assert_eq!(body["model"], "claude-opus-5-5");
    assert_eq!(body["stream"], true);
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

#[tokio::test]
#[ignore = "requires the pinned Claude Agent SDK bundled executable"]
async fn official_cli_rejects_a_model_tool_proposal_outside_the_catalogue() {
    let model = MockModel::start(
        SCOPED_CREDENTIAL,
        vec![Reply::Tool {
            name: "unavailable_sample_tool",
            input: json!({"title":"Atlas"}),
        }],
    ).await;
    let root = scratch();
    let request = request();
    let binary = std::env::var_os("GALARIS_TEST_CLAUDE_CLI").expect("set the bundled CLI path");
    let driver = driver(&root.0, binary.into(), &request, model.url.as_str());
    let events = timeout(Duration::from_secs(30), driver.stream(request).collect::<Vec<_>>())
        .await
        .expect("pinned CLI tool qualification deadline");
    assert!(matches!(
        events.last(),
        Some(Err(InferenceError::Protocol("Claude Agent attempted an unadmitted tool call.")))
    ));
    assert!(!events.iter().any(|event| matches!(event, Ok(DriverEvent::Completed(_)))));
    assert!(model.verify()[0]["tools"].as_array().is_none_or(Vec::is_empty));
}
