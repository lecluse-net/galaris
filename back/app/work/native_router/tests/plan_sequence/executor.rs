//! Validate the physical evidence and milestones of each isolated leaf.
use super::*;
use embedded_anthropic::fixture;

pub(super) async fn serve(
    State(sequence): State<Arc<Sequence>>,
    headers: HeaderMap,
    Json(request): Json<Value>,
) -> axum::response::Response {
    assert_eq!(headers["x-api-key"], fixture::SECRET);
    assert_eq!(request["model"], fixture::EXECUTOR);
    let system = match &request["system"] {
        Value::String(text) => text.clone(),
        Value::Array(parts) => parts
            .iter()
            .filter_map(|part| part["text"].as_str())
            .collect::<Vec<_>>()
            .join("\n"),
        _ => panic!("missing leaf context"),
    };
    let messages = request["messages"].as_array().unwrap();
    let last = &messages.last().unwrap()["content"];
    let receipt = last
        .as_array()
        .and_then(|blocks| blocks.iter().find(|block| block["type"] == "tool_result"));
    let stage = if let Some(reply) = receipt {
        let body = fixture::prompt(&reply["content"]);
        if reply["tool_use_id"] == "toolu_1" {
            let view: Value = serde_json::from_str(body).expect(body);
            assert_eq!(view["progress"]["done"], 2);
            assert_eq!(view["progress"]["total"], 4);
            assert_eq!(view["progress"]["percent"], 50);
            assert_eq!(view["progress"]["current"], STEPS[2].label);
            assert_eq!(view["work_plan_revision"], 0);
            assert!(view.get("lease_token").is_none());
            Stage::Milestone
        } else {
            assert_eq!(reply["tool_use_id"], "toolu_2");
            assert!(body.contains("recorded"), "{body}");
            Stage::Leaf(sequence.outcome.tracked().unwrap())
        }
    } else {
        let prompt = fixture::prompt(last);
        let ordinal = STEPS
            .iter()
            .position(|step| prompt.contains(step.objective))
            .expect(prompt);
        if sequence.outcome.tracked() != Some(ordinal) {
            Stage::Leaf(ordinal)
        } else if sequence.outcome == Outcome::Grouped {
            Stage::Inspect
        } else {
            Stage::Milestone
        }
    };
    sequence.observed.lock().unwrap().push(stage);
    let ordinal = match stage {
        Stage::Leaf(i) => i,
        Stage::Inspect | Stage::Milestone => sequence.outcome.tracked().unwrap(),
        _ => unreachable!(),
    };
    if sequence.outcome.tracked() == Some(ordinal) {
        let mut names = request["tools"]
            .as_array()
            .unwrap()
            .iter()
            .map(|tool| tool["name"].as_str().unwrap())
            .collect::<Vec<_>>();
        names.sort_unstable();
        assert_eq!(
            names,
            ["mcp__galaris__work_get", "mcp__galaris__work_update"]
        );
    } else {
        assert!(request["tools"].is_null() || request["tools"] == json!([]));
    }
    assert_leaf_context(&sequence, ordinal, &system).await;
    if stage == Stage::Inspect {
        let current = leaves(&sequence.pool, *sequence.root.get().unwrap()).await;
        let args = json!({"work_id": format!("galaris://work/{}",current[2].id)});
        return fixture::propose(fixture::EXECUTOR, 1, "mcp__galaris__work_get", args);
    }
    if stage == Stage::Milestone {
        let args = json!({"plan":{"key":"revision","label":"Review draft","state":"done",
            "observation":"Applied the synthetic corrections."}});
        return fixture::propose(fixture::EXECUTOR, 2, "mcp__galaris__work_update", args);
    }
    if ordinal == 0 {
        sequence.first_started.add_permits(1);
        sequence.release_first.acquire().await.unwrap().forget();
    }
    if ordinal == 1
        && (matches!(
            sequence.outcome,
            Outcome::FailSecond | Outcome::FailAfterUpdate | Outcome::Closing
        ) || (sequence.outcome == Outcome::RetryClosing
            && sequence
                .observed
                .lock()
                .unwrap()
                .iter()
                .filter(|s| **s == Stage::Leaf(1))
                .count()
                == 1))
    {
        return (
            StatusCode::UNPROCESSABLE_ENTITY,
            Json(json!({"error":{"type":"invalid_request_error","message":"Synthetic review provider refusal"}})),
        ).into_response();
    }
    assert!(ordinal < 2 || sequence.outcome != Outcome::FailSecond);
    // The Work worker owns the tool-using SDK turn. Restart it while the
    // next text leaf is in flight on the independent inference worker.
    if ordinal == 3 && sequence.outcome == Outcome::Grouped {
        sequence.middle_started.add_permits(1);
        sequence.release_middle.acquire().await.unwrap().forget();
    }
    fixture::message(
        fixture::EXECUTOR,
        3,
        json!({"type":"text","text":""}),
        json!({"type":"text_delta","text":STEPS[ordinal].result}),
        "end_turn",
        (7, STEPS[ordinal].output_tokens as u32),
    )
    .into_response()
}
