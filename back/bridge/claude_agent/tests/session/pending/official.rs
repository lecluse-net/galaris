use std::{
    fs::DirBuilder,
    os::unix::fs::DirBuilderExt,
    path::{Path, PathBuf},
    time::Duration,
};

use crate::bridge::claude_agent::{ClaudeConfig, ClaudeDriver, ClaudeGrant, SessionReceipt, Workspace};
use crate::bridge::claude_agent::tests::model::{MockModel, Reply};
use futures_util::StreamExt;
use url::Url;

use crate::app::{
    inference::contracts::{
        DriverEvent, InferenceDriver, InferenceOrigin, InferenceRequest, ModelParameters, Output,
    },
};

use super::*;

const ORIGINAL: &str = "Recherche cette équipe.";
const FOLLOW_UP: &str = "Continue à partir du résultat d’autorisation.";
const RESPONSE: &str = "Reprise synthétique achevée.";

#[tokio::test]
#[ignore = "requires the pinned Claude Agent SDK bundled executable"]
async fn official_cli_restores_the_exact_decision_without_replaying_the_tool() {
    let model = MockModel::start(
        "galaris-deep-v1.synthetic-resume",
        vec![Reply::Text(&[RESPONSE]), Reply::Text(&[RESPONSE])],
    ).await;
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
        &model.url,
        capsule
            .resolve(CALL, &arguments, ToolDecision::Approved("{\"items\":[]}"))
            .unwrap(),
    )
    .await;
    run_resume(
        &root.0,
        &binary,
        &model.url,
        capsule
            .resolve(CALL, &arguments, ToolDecision::Denied)
            .unwrap(),
    )
    .await;
    let requests = model.verify();
    assert!(requests.iter().all(|request| request["stream"] == true));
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
        let last = messages.iter().rposition(|message| message["role"] == "user").unwrap();
        assert!(messages[last]["content"].to_string().contains(FOLLOW_UP));
        assert!(messages[last+1..].iter().all(|message| message["role"] == "system"));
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
            crate::bridge::claude_agent::execution::WIRE_MODEL.into(),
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
