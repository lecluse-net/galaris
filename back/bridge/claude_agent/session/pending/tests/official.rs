use std::{
    fs::DirBuilder,
    os::unix::fs::DirBuilderExt,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::Duration,
};

use axum::{Json, Router, extract::State, routing::post};
use futures_util::StreamExt;
use url::Url;

use crate::app::{
    harness::contracts::{
        DriverEvent, InferenceDriver, InferenceOrigin, InferenceRequest, ModelParameters, Output,
    },
    harness::claude::{ClaudeConfig, ClaudeDriver, ClaudeGrant, SessionReceipt, Workspace},
};

use super::*;

const MODEL: &str = "claude-sonnet-4-6";
const ORIGINAL: &str = "Recherche cette équipe.";
const FOLLOW_UP: &str = "Continue à partir du résultat d’autorisation.";
const RESPONSE: &str = "Reprise synthétique achevée.";

#[tokio::test]
#[ignore = "requires the pinned Claude Agent SDK bundled executable"]
async fn official_cli_restores_the_exact_decision_without_replaying_the_tool() {
    let captured = Arc::new(Mutex::new(Vec::new()));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = Url::parse(&format!("http://{}", listener.local_addr().unwrap())).unwrap();
    let app = Router::new()
        .route(
            "/v1/messages/count_tokens",
            post(|| async { Json(json!({"input_tokens":11})) }),
        )
        .route("/v1/messages", post(model))
        .with_state(Arc::clone(&captured));
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let binary = PathBuf::from(
        std::env::var_os("GALARIS_TEST_CLAUDE_CLI").expect("set the bundled CLI path"),
    );
    let test_root =
        PathBuf::from(std::env::var_os("TMPDIR").expect("set the container scratch path"))
            .join(format!("galaris-claude-approval-test-{}", Uuid::new_v4()));
    DirBuilder::new().mode(0o700).create(&test_root).unwrap();
    let root = Workspace(test_root);

    let session_id = Uuid::new_v4();
    let (arguments, rows) = fixture(session_id);
    let capsule =
        PendingToolSession::from_raw(&encode_rows(&rows), session_id, CALL, &arguments).unwrap();
    run_resume(
        &root.0,
        &binary,
        &url,
        capsule
            .resolve(CALL, &arguments, ToolDecision::Approved("{\"items\":[]}"))
            .unwrap(),
    )
    .await;
    run_resume(
        &root.0,
        &binary,
        &url,
        capsule
            .resolve(CALL, &arguments, ToolDecision::Denied)
            .unwrap(),
    )
    .await;
    server.abort();
    let requests = captured.lock().unwrap();
    assert_eq!(requests.len(), 2);
    for (request, (content, is_error)) in requests
        .iter()
        .zip([("{\"items\":[]}", false), (DENIED, true)])
    {
        let messages = request["messages"].as_array().unwrap();
        assert_eq!(
            messages
                .iter()
                .filter(|message| message["content"].to_string().contains(ORIGINAL))
                .count(),
            1
        );
        assert!(
            messages.last().unwrap()["content"]
                .to_string()
                .contains(FOLLOW_UP)
        );
        let blocks: Vec<_> = messages
            .iter()
            .filter_map(|message| message["content"].as_array())
            .flatten()
            .collect();
        let calls: Vec<_> = blocks
            .iter()
            .filter(|block| block["type"] == "tool_use")
            .collect();
        let results: Vec<_> = blocks
            .iter()
            .filter(|block| block["type"] == "tool_result")
            .collect();
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0]["id"], CALL);
        assert_eq!(calls[0]["name"], WIRE_NAME);
        assert_eq!(calls[0]["input"], Value::Object(arguments.clone()));
        assert_eq!(results.len(), 1);
        assert_eq!(
            *results[0],
            &result_message(CALL, content, is_error)["content"][0]
        );
    }
}

async fn run_resume(root: &Path, binary: &Path, url: &Url, continuation: ToolContinuation) {
    let submission = Uuid::new_v4();
    let request = InferenceRequest {
        run_id: submission,
        llm_id: 17,
        origin: InferenceOrigin::Deep {
            session_id: Uuid::new_v4(),
            submission_id: submission,
        },
        prompt: FOLLOW_UP.into(),
        system_prompt: "Synthetic continuation fixture.".into(),
        history: vec![],
        parameters: ModelParameters::default(),
        output: Output::Text,
        purpose: "conversation.deep".into(),
        deadline_seconds: None,
    };
    let driver = ClaudeDriver::new(
        ClaudeConfig::new(
            binary.into(),
            root.into(),
            url.clone(),
            MODEL.into(),
            ClaudeGrant::new(
                submission,
                request.llm_id,
                "galaris-deep-v1.synthetic-resume".into(),
            ),
        )
        .unwrap()
        .resume_tool_session(continuation, SessionReceipt::default()),
    );
    let events = tokio::time::timeout(
        Duration::from_secs(30),
        driver.stream(request).collect::<Vec<_>>(),
    )
    .await
    .expect("pinned CLI qualification deadline");
    for event in &events {
        assert!(
            event.is_ok(),
            "unexpected continuation error: {:?}",
            event.as_ref().err()
        );
    }
    assert!(
        matches!(events.last(), Some(Ok(DriverEvent::Completed(result))) if result.text == RESPONSE && result.usage.tool_calls == 0)
    );
}

async fn model(
    State(captured): State<Arc<Mutex<Vec<Value>>>>,
    Json(request): Json<Value>,
) -> ([(&'static str, &'static str); 1], String) {
    let mut message = json!({"type":"message","id":"msg_approval_continuation","role":"assistant",
        "model":MODEL,"content":[{"type":"text","text":RESPONSE}],"stop_reason":"end_turn",
        "stop_sequence":null,"usage":{"input_tokens":11,"output_tokens":4}});
    if request["stream"] != true {
        return ([("content-type", "application/json")], message.to_string());
    }
    captured.lock().unwrap().push(request);
    message["content"] = json!([]);
    message["stop_reason"] = Value::Null;
    let frames = [
        json!({"type":"message_start","message":message}),
        json!({"type":"content_block_start","index":0,"content_block":{"type":"text","text":""}}),
        json!({"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":RESPONSE}}),
        json!({"type":"content_block_stop","index":0}),
        json!({"type":"message_delta","delta":{"stop_reason":"end_turn","stop_sequence":null},"usage":{"output_tokens":4}}),
        json!({"type":"message_stop"}),
    ];
    let body = frames
        .iter()
        .map(|frame| {
            format!(
                "event: {}\ndata: {frame}\n\n",
                frame["type"].as_str().unwrap()
            )
        })
        .collect();
    ([("content-type", "text/event-stream")], body)
}
