use std::sync::Mutex;

use serde_json::json;
use uuid::Uuid;

use super::*;
use crate::app::inference::contracts::{
    DriverStream, InferenceOrigin, ModelParameters, PromptMessage, PromptRole, Usage,
};

struct ScriptedDriver(Mutex<Option<Vec<Result<DriverEvent, InferenceError>>>>);

impl InferenceDriver for ScriptedDriver {
    fn stream(&self, _: InferenceRequest) -> DriverStream {
        Box::pin(futures_util::stream::iter(
            self.0.lock().unwrap().take().unwrap(),
        ))
    }
}

fn request(origin: InferenceOrigin) -> InferenceRequest {
    InferenceRequest {
        run_id: Uuid::new_v4(),
        llm_id: 1,
        origin,
        prompt: "Réponds au message.".into(),
        system_prompt: "Instruction synthétique.".into(),
        history: vec![PromptMessage {
            role: PromptRole::User,
            content: "Bonjour".into(),
        }],
        parameters: ModelParameters::default(),
        output: Output::Text,
        purpose: "synthetic_test".into(),
        deadline_seconds: None,
    }
}

#[tokio::test]
async fn specialized_decisions_use_the_same_terminal_contract() {
    for (choice, expected_success) in [("go", true), ("other", false)] {
        let mut request = request(InferenceOrigin::Standalone);
        request.output = Output::Decision {
            questions: serde_json::from_value(json!({
                "route": {"type":"choice", "instructions":"Choose a route", "criteria":{"go":"Proceed"}}
            }))
            .unwrap(),
        };
        let driver = ScriptedDriver(Mutex::new(Some(vec![Ok(DriverEvent::Completed(
            Completion {
                structured_output: Some(json!({
                    "model":"synthetic-decision",
                    "answers":{"route":{"type":"choice","choice":choice}}
                })),
                ..Completion::default()
            },
        ))])));
        let events =
            InferenceFacade::physical_stream(&driver, request, CancellationToken::new())
                .collect::<Vec<_>>()
                .await;
        let [
            PhysicalAgentEvent::Result {
                result,
                retry: None,
            },
        ] = events.as_slice()
        else {
            panic!("expected one terminal decision result");
        };
        assert_eq!(result.success, expected_success);
        if expected_success {
            assert_eq!(
                result.structured_output.as_ref().unwrap()["answers"]["route"]["choice"],
                "go"
            );
        } else {
            assert!(result.structured_output.is_none());
        }
    }
}

#[tokio::test]
async fn all_origins_fold_the_same_stream_and_keep_the_final_answer() {
    let id = Uuid::new_v4();
    let host = std::env::var("APP_HOST").unwrap_or_else(|_| "http://localhost:8484".into());
    let link = format!("{}/files?uri=file%3A%2F%2F{id}", host.trim_end_matches('/'));
    for origin in [
        InferenceOrigin::Standalone,
        InferenceOrigin::Work {
            work_id: id,
            attempt_id: id,
        },
        InferenceOrigin::Conversation { round_id: id },
        InferenceOrigin::Deep {
            session_id: id,
            submission_id: id,
        },
    ] {
        let driver = ScriptedDriver(Mutex::new(Some(vec![
            Ok(DriverEvent::Message(AIMessage::text(
                format!("Draft [file]({}", &link[..3]),
                "1",
            ))),
            Ok(DriverEvent::Message(AIMessage::text(
                format!("{})", &link[3..]),
                "1",
            ))),
            Ok(DriverEvent::Completed(Completion {
                text: format!("Final answer: {link}"),
                usage: Usage {
                    input_tokens: 11,
                    output_tokens: 4,
                    requests: 1,
                    ..Usage::default()
                },
                ..Completion::default()
            })),
        ])));
        let events = InferenceFacade::stream(&driver, request(origin))
            .collect::<Vec<_>>()
            .await;
        let [
            AgentEvent::Message { message: first },
            AgentEvent::Message { message: second },
            AgentEvent::Result { result },
        ] = events.as_slice()
        else {
            panic!("expected two fragments and one result")
        };
        assert_eq!(first.content, "Draft [file](");
        assert_eq!(second.content, format!("file://{id})"));
        assert_eq!(
            result.messages[0].content,
            format!("Draft [file](file://{id})")
        );
        assert_eq!(result.result, format!("Final answer: file://{id}"));
        assert_eq!(result.usage.requests, 1);
    }
}

#[tokio::test]
async fn text_streams_keep_independent_tails_and_replace_them_on_snapshot() {
    let host = std::env::var("APP_HOST").unwrap_or_else(|_| "http://localhost:8484".into());
    let host = host.trim_end_matches('/');
    let id = Uuid::new_v4();
    let file = format!("{host}/files?uri=file%3A%2F%2F{id}");
    let work = format!("{host}/work?work_id={id}");
    let mut snapshot = AIMessage::text(format!("Revised: {work}"), "b");
    snapshot.stream_mode = StreamMode::Snapshot;
    snapshot.stream_complete = Some(true);
    let mut tool = AIMessage::thinking(file.clone(), "tool");
    tool.tool_name = Some("lookup".into());
    tool.tool_arguments = Some(serde_json::Map::from_iter([("input".into(), json!(file))]));
    let driver = ScriptedDriver(Mutex::new(Some(vec![
        Ok(DriverEvent::Message(AIMessage::text(file.clone(), "a"))),
        Ok(DriverEvent::Message(AIMessage::text(
            format!("Draft: {file}"),
            "b",
        ))),
        Ok(DriverEvent::Message(tool)),
        Ok(DriverEvent::Message(snapshot)),
        Ok(terminal_candidate()),
    ])));
    let events = InferenceFacade::physical_tool_stream(
        &driver,
        request(InferenceOrigin::Work {
            work_id: id,
            attempt_id: Uuid::new_v4(),
        }),
        CancellationToken::new(),
    )
    .collect::<Vec<_>>()
    .await;
    let Some((PhysicalAgentEvent::Result { result, .. }, live)) = events.split_last() else {
        panic!("expected a terminal result");
    };
    assert!(result.success);
    let mut text = HashMap::<&str, String>::new();
    for event in live {
        let PhysicalAgentEvent::Message { message } = event else {
            panic!("unexpected early result");
        };
        if message.tool_name.is_none() {
            assert!(!message.content.contains(host));
            let block = text
                .entry(message.stream_id.as_deref().unwrap())
                .or_default();
            if message.stream_mode == StreamMode::Snapshot {
                block.clear();
            }
            block.push_str(&message.content);
        }
    }
    assert_eq!(text["a"], format!("file://{id}"));
    assert_eq!(text["b"], format!("Revised: galaris://work/{id}"));
    assert_eq!(result.messages[0].content, text["a"]);
    assert_eq!(result.messages[1].content, text["b"]);
    assert_eq!(result.messages[1].stream_complete, Some(true));
    assert_eq!(result.messages[2].content, file);
    assert_eq!(
        result.messages[2].tool_arguments.as_ref().unwrap()["input"],
        file
    );
}

#[tokio::test]
async fn json_schema_is_checked_locally_after_the_provider_finishes() {
    let mut request = request(InferenceOrigin::Standalone);
    request.output = Output::Json {
        name: "summary".into(),
        schema: json!({"type":"object","properties":{"summary":{"type":"string","minLength":3}},
                        "required":["summary"],"additionalProperties":false}),
    };
    let driver = ScriptedDriver(Mutex::new(Some(vec![Ok(DriverEvent::Completed(
        Completion {
            text: r#"{"summary":"x"}"#.into(),
            usage: Usage {
                requests: 1,
                ..Usage::default()
            },
            ..Completion::default()
        },
    ))])));
    let result = InferenceFacade::run(&driver, request.clone()).await;
    assert!(!result.success);
    assert!(result.structured_output.is_none());
    assert_eq!(result.usage.requests, 1);

    let data = json!({"summary":"http://localhost:8484/files?uri=file%3A%2F%2F9df04528-15c7-41c5-9415-657437ba65f4"});
    let driver = ScriptedDriver(Mutex::new(Some(vec![Ok(DriverEvent::Completed(
        Completion {
            text: data.to_string(),
            ..Completion::default()
        },
    ))])));
    let result = InferenceFacade::run(&driver, request).await;
    assert!(result.success);
    assert_eq!(result.result, data.to_string());
    assert_eq!(result.structured_output, Some(data));
}

#[tokio::test]
async fn truncated_stream_preserves_fragments_and_emits_failed_result() {
    let driver = ScriptedDriver(Mutex::new(Some(vec![Ok(DriverEvent::Message(
        AIMessage::text("Partiel".into(), "1"),
    ))])));
    let result = InferenceFacade::run(&driver, request(InferenceOrigin::Standalone)).await;
    assert!(!result.success);
    assert_eq!(result.messages[0].content, "Partiel");
    assert!(result.result.is_empty());
}

fn terminal_candidate() -> DriverEvent {
    DriverEvent::Completed(Completion {
        text: "Final candidate".into(),
        usage: Usage {
            input_tokens: 7,
            output_tokens: 4,
            requests: 1,
            ..Usage::default()
        },
        finish_reason: Some("stop".into()),
        ..Completion::default()
    })
}

#[tokio::test]
async fn malformed_tail_keeps_first_completion_usage_but_never_publishes_success() {
    let protocol =
        InferenceError::Protocol("The driver emitted an event after its terminal result.");
    let transport = InferenceError::Unavailable("Synthetic transport failure during cleanup.");
    for (tail, expected) in [
        (Ok(terminal_candidate()), protocol),
        (
            Ok(DriverEvent::Message(AIMessage::text("Late".into(), "2"))),
            protocol,
        ),
        (Err(transport), transport),
    ] {
        let driver = ScriptedDriver(Mutex::new(Some(vec![
            Ok(DriverEvent::Message(AIMessage::text("Partial".into(), "1"))),
            Ok(terminal_candidate()),
            tail,
        ])));
        let events = InferenceFacade::physical_stream(
            &driver,
            request(InferenceOrigin::Standalone),
            CancellationToken::new(),
        )
        .collect::<Vec<_>>()
        .await;
        let [
            PhysicalAgentEvent::Message { message },
            PhysicalAgentEvent::Result {
                result,
                retry: None,
            },
        ] = events.as_slice()
        else {
            panic!("expected one fragment and one failed result without a retry");
        };
        assert_eq!(message.content, "Partial");
        assert!(!result.success);
        assert_eq!(result.metadata["error"], expected.to_string());
        assert_eq!(result.metadata["finish_reason"], "stop");
        assert_eq!(result.usage.input_tokens, 7);
        assert_eq!(result.usage.output_tokens, 4);
        assert_eq!(result.usage.requests, 1);
        assert!(result.result.is_empty());
    }
}

struct PendingAfterCompletion;

impl InferenceDriver for PendingAfterCompletion {
    fn stream(&self, _: InferenceRequest) -> DriverStream {
        Box::pin(
            futures_util::stream::iter([Ok(terminal_candidate())])
                .chain(futures_util::stream::pending()),
        )
    }
}

#[tokio::test]
async fn cancellation_and_deadline_still_apply_while_waiting_for_driver_eof() {
    for cancel in [true, false] {
        let cancellation = CancellationToken::new();
        let mut input = request(InferenceOrigin::Standalone);
        if !cancel {
            input.deadline_seconds = Some(0.5);
        }
        let mut events = InferenceFacade::stream_with_cancellation(
            &PendingAfterCompletion,
            input,
            cancellation.clone(),
        );
        if cancel {
            assert!(futures_util::poll!(events.next()).is_pending());
            cancellation.cancel();
        }
        let Some(AgentEvent::Result { result }) = events.next().await else {
            panic!("expected failed terminal while the driver never closed");
        };
        assert!(!result.success);
        let expected = if cancel {
            InferenceError::Cancelled
        } else {
            InferenceError::Deadline
        };
        assert_eq!(result.metadata["error"], expected.to_string());
        assert_eq!(result.usage.requests, 1);
        assert!(events.next().await.is_none());
    }
}

#[test]
fn provider_decides_sampling_and_can_receive_a_media_only_turn() {
    let mut input = request(InferenceOrigin::Standalone);
    input.prompt.clear();
    input.parameters.temperature = Some(2.5);
    assert!(validate_request(&input).is_ok());
    input.parameters.temperature = Some(f64::NAN);
    assert!(validate_request(&input).is_err());
}

#[test]
fn inference_keeps_an_absent_or_distant_deadline() {
    let mut input = request(InferenceOrigin::Standalone);
    assert!(validate_request(&input).unwrap().0.is_none());
    input.deadline_seconds = Some(31_536_000_000.0);
    assert_eq!(
        validate_request(&input).unwrap().0,
        Some(Duration::from_secs(31_536_000_000))
    );
    for seconds in [0.0, f64::INFINITY, f64::NAN, -1.0] {
        input.deadline_seconds = Some(seconds);
        assert!(validate_request(&input).is_err());
    }
}

#[tokio::test]
async fn stalled_close_releases_the_driver_and_keeps_a_completed_answer() {
    let result = tokio::time::timeout(
        Duration::from_secs(15),
        InferenceFacade::run(
            &PendingAfterCompletion,
            request(InferenceOrigin::Standalone),
        ),
    )
    .await
    .expect("a stalled tail must release the driver");
    assert!(result.success);
    assert_eq!(result.result, "Final candidate");
    assert_eq!(result.usage.requests, 1);
}

#[tokio::test]
async fn cancellation_keeps_fragments_and_finishes_a_nonresponsive_provider() {
    struct HangingDriver;
    impl InferenceDriver for HangingDriver {
        fn stream(&self, _: InferenceRequest) -> DriverStream {
            let first = Ok(DriverEvent::Message(AIMessage::text("Partiel".into(), "1")));
            Box::pin(futures_util::stream::iter([first]).chain(futures_util::stream::pending()))
        }
    }

    let cancellation = CancellationToken::new();
    let mut events = InferenceFacade::stream_with_cancellation(
        &HangingDriver,
        request(InferenceOrigin::Standalone),
        cancellation.clone(),
    );
    assert!(matches!(
        events.next().await,
        Some(AgentEvent::Message { .. })
    ));
    cancellation.cancel();
    let Some(AgentEvent::Result { result }) = events.next().await else {
        panic!("expected terminal after cancellation");
    };
    assert!(!result.success);
    assert_eq!(result.messages[0].content, "Partiel");
    assert_eq!(
        result.metadata["error"],
        InferenceError::Cancelled.to_string()
    );
    assert!(events.next().await.is_none());
}

#[tokio::test]
async fn only_external_chat_text_accepts_a_confirmed_token_limit() {
    for (chat, structured, reason, late, success) in [
        (false, false, "length", false, false),
        (true, false, "length", false, true),
        (true, true, "length", false, false),
        (true, false, "length", true, false),
        (true, false, "refusal", false, false),
    ] {
        let mut request = request(InferenceOrigin::Standalone);
        if structured {
            request.output = Output::Json {
                name: "result".into(),
                schema: json!({"type":"object"}),
            };
        }
        let mut events = vec![
            Ok(DriverEvent::Message(AIMessage::text(
                "Texte limité".into(),
                "text",
            ))),
            Ok(DriverEvent::Completed(Completion {
                text: "Texte limité".into(),
                finish_reason: Some(reason.into()),
                usage: Usage {
                    input_tokens: 12,
                    output_tokens: 5,
                    ..Usage::default()
                },
                ..Completion::default()
            })),
        ];
        if late {
            events.push(Ok(DriverEvent::Message(AIMessage::text(
                "Tardif".into(),
                "late",
            ))));
        }
        let driver = ScriptedDriver(Mutex::new(Some(events)));
        let cancellation = CancellationToken::new();
        let mut stream = if chat {
            InferenceFacade::physical_chat_protocol_stream(
                &driver,
                request,
                cancellation,
                false,
            )
        } else {
            InferenceFacade::physical_stream(&driver, request, cancellation)
        };
        loop {
            let event = stream
                .next()
                .await
                .expect("inference must emit one terminal result");
            if let PhysicalAgentEvent::Result { result, .. } = event {
                assert_eq!(
                    result.success, success,
                    "chat={chat}, structured={structured}, late={late}, {reason}"
                );
                assert_eq!(result.result, if success { "Texte limité" } else { "" });
                assert_eq!(
                    (result.usage.input_tokens, result.usage.output_tokens),
                    (12, 5)
                );
                assert_eq!(result.metadata["finish_reason"], reason);
                assert!(stream.next().await.is_none());
                break;
            }
        }
    }
}

#[tokio::test]
async fn tool_output_is_accepted_only_from_the_registered_output_tool() {
    for (finish, payload, expected) in [
        ("tool_use", Some(json!({"decision": true})), true),
        ("tool_use", Some(json!({"decision": "true"})), false),
        ("tool_use", None, false),
        ("length", Some(json!({"decision": true})), false),
    ] {
        let mut request = request(InferenceOrigin::Standalone);
        request.output = Output::ToolJson {
            name: "final_result".into(),
            schema: json!({"type":"object","properties":{"decision":{"type":"boolean"}},
                            "required":["decision"],"additionalProperties":false}),
        };
        let driver = ScriptedDriver(Mutex::new(Some(vec![Ok(DriverEvent::Completed(
            Completion {
                text: r#"{"decision":true}"#.into(),
                structured_output: payload,
                usage: Usage {
                    requests: 1,
                    ..Usage::default()
                },
                finish_reason: Some(finish.into()),
                ..Completion::default()
            },
        ))])));
        let result = InferenceFacade::run(&driver, request).await;
        assert_eq!(result.success, expected);
        assert_eq!(
            result.structured_output,
            expected.then(|| json!({"decision": true}))
        );
        assert_eq!(result.usage.requests, 1);
    }
}
