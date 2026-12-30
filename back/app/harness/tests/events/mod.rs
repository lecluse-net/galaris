use super::super::contracts::AIMessage;
use super::*;
use futures_util::stream;
use serde_json::json;

#[tokio::test]
async fn managed_failure_keeps_one_charge_and_discards_the_entire_private_response() {
    let attempt = AgentAttempt {
        call_id: Uuid::new_v4(),
        attempt_id: Uuid::new_v4(),
    };
    let mut result = AIResult::from_prompts("private prompt".into(), "private system".into());
    result.result = "private answer".into();
    result.structured_output = Some(json!({"private":true}));
    result
        .messages
        .push(AIMessage::text("private draft".into(), "private"));
    result.tools_used.push("private tool".into());
    result
        .metadata
        .insert("native_session".into(), json!("private session"));
    result
        .metadata
        .insert("runtime_wait".into(), json!(["private"]));
    result.usage.requests = 1;
    result.usage.input_tokens = 13;
    result.usage.output_tokens = 7;
    result.cost = 0.125;
    let candidate = || AgentEvent::Result {
        result: Box::new(result.clone()),
    };
    let broken = stream::iter([candidate(), candidate()]).boxed();
    let failure = attempt
        .supervised(
            broken,
            &tokio_util::sync::CancellationToken::new(),
            || async { Ok::<_, ()>(true) },
        )
        .await
        .unwrap()
        .expect("a malformed conclusion is not a disconnect");
    assert!(!failure.success);
    assert_eq!(failure.usage, result.usage);
    assert_eq!(failure.cost, result.cost);
    assert_eq!(failure.metadata["error_code"], "protocol");
    assert_eq!(failure.metadata["sequence"], 1);
    assert_eq!(
        failure.metadata["producer"],
        json!(Producer::AgentCall(attempt))
    );
    assert!(!json!(failure).to_string().contains("private"));
}

#[tokio::test]
async fn attempt_owns_sequence_and_stops_at_one_terminal_even_if_adapter_breaks_protocol() {
    let call_id = Uuid::new_v4();
    let request: InferenceRequest = serde_json::from_value(json!({
        "run_id":call_id,"llm_id":1,"prompt":"test","purpose":"agent.exec"
    }))
    .unwrap();
    let fragment = || AgentEvent::Message {
        message: AIMessage::text("answer".into(), "same-block"),
    };
    for case in ["closed", "missing", "extra", "duplicate", "stalled"] {
        let attempt = AgentAttempt {
            call_id,
            attempt_id: Uuid::new_v4(),
        };
        let mut source = vec![fragment(), fragment()];
        let candidate = || {
            let mut result = AIResult::new(&request);
            result.cost = 0.125;
            result.result = "provisional".into();
            AgentEvent::Result {
                result: Box::new(result),
            }
        };
        if case != "missing" {
            source.push(candidate());
        }
        match case {
            "extra" => source.push(fragment()),
            "duplicate" => source.push(candidate()),
            _ => {}
        }
        let source = if case == "stalled" {
            stream::iter(source).chain(stream::pending()).boxed()
        } else {
            stream::iter(source).boxed()
        };
        let events = tokio::time::timeout(
            Duration::from_secs(10),
            attempt.observe(&request, source).collect::<Vec<_>>(),
        )
        .await
        .expect("a harness cannot hold the conclusion indefinitely");
        assert_eq!(events.len(), 3);
        for (index, event) in events.iter().enumerate() {
            assert_eq!(event.sequence, index as u64 + 1);
            assert_eq!(event.producer, Producer::AgentCall(attempt));
        }
        let terminal = serde_json::to_value(&events[2]).unwrap();
        assert_eq!(terminal["producer"]["level"], "agent_call");
        assert_eq!(
            terminal["producer"]["attempt_id"],
            json!(attempt.attempt_id)
        );
        assert_eq!(
            terminal["result"]["success"],
            matches!(case, "closed" | "stalled"),
            "{case}"
        );
        if case != "missing" {
            assert_eq!(terminal["result"]["cost"], 0.125);
        }
        if !matches!(case, "closed" | "stalled") {
            assert_eq!(terminal["result"]["result"], "");
        }
        assert_eq!(
            terminal["result"]["metadata"]["producer"],
            terminal["producer"]
        );
        assert_eq!(terminal["result"]["metadata"]["sequence"], 3);
    }
}
