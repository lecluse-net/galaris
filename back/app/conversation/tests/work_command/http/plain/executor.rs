//! Chat and dispatch use the low-cost Rig provider. The admitted EXEC model
//! is served over the Anthropic protocol through the real loopback gateway.
use super::*;
use crate::app::inference::embedded_anthropic::fixture::{
    self as wire, EXECUTOR, PLANNER, SECRET, message,
};
use axum::http::HeaderMap;

fn assert_objective(prompt: &str, held: bool) {
    if prompt.contains(REPLACE_DEMAND) {
        assert!(!prompt.contains(EXTRA));
    } else if prompt.contains(SUBMIT_DEMAND) {
        assert_eq!(prompt.matches(EXTRA).count(), 1);
        assert_eq!(prompt.matches(HELD_EXTRA).count(), usize::from(held));
    }
    assert!(prompt.contains(PREPARED_CONTEXT), "{prompt}");
}

pub(super) async fn reply(
    State(fixture): State<Arc<DispatcherFixture>>,
    headers: HeaderMap,
    Json(request): Json<Value>,
) -> impl IntoResponse {
    assert_eq!(headers.get("x-api-key").unwrap(), SECRET);
    let model = request["model"].as_str().unwrap();
    assert!(matches!(model, EXECUTOR | PLANNER));
    let structured = request["tools"][0]["name"] == "final_result";
    assert_eq!(request["stream"], true);
    let last = &request["messages"].as_array().unwrap().last().unwrap()["content"];
    let result = last
        .as_array()
        .and_then(|blocks| blocks.iter().find(|block| block["type"] == "tool_result"));
    let prompt = if let Some(result) = result {
        assert_ne!(result["is_error"], true, "{result}");
        result["content"]
            .as_str()
            .or_else(|| result["content"][0]["text"].as_str())
            .expect("directory result")
    } else {
        wire::prompt(last)
    };
    let peer = *fixture.peer.lock().unwrap();
    let (phase, fields) = if let Some(peer) = peer {
        let tools = request["tools"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|tool| tool["name"].as_str()?.strip_prefix("mcp__galaris__"))
            .collect::<Vec<_>>();
        delegation::answer(&tools, prompt, result.is_some(), peer)
    } else if fixture.retry {
        assert_eq!(model, PLANNER);
        assert_objective(prompt, false);
        assert!(request.to_string().contains("Organization: tracked"));
        (Phase::Execute, None)
    } else if model == PLANNER && structured {
        assert!(prompt.contains(PLANNED_DEMAND), "{prompt}");
        let mut plan = json!({
            "brief":{"objective":format!("<p>{PLANNED_DEMAND}")},
            "steps":[{"label":LEAF_LABEL,"objective":format!("<p><em>{LEAF_DEMAND}"),
                      "requirement_ids":["demand"],"effort":"high","organization":"tracked","tools":[],"steps":[],
                      "item_count":1,"item_work":"substantial","collection":null}],
        });
        if prompt.contains(clarification::DETAIL) {
            if prompt.contains(clarification::PLAN_ANSWER) {
                assert!(prompt.contains("amendment-2"));
                plan["steps"][0]["requirement_ids"] = json!(["demand", "amendment-2"]);
            } else if !prompt.contains("answer\":null") {
                plan = json!({"clarification_questions":["Which coastline?"],"steps":[]});
            }
        }
        (Phase::Plan, Some(plan))
    } else if model == PLANNER && prompt.contains(LEAF_DEMAND) && !prompt.contains(LEAF_RESULT) {
        assert!(request.to_string().contains("work_update"));
        (Phase::Leaf, None)
    } else if model == PLANNER {
        assert_eq!(request["temperature"], 0.2);
        assert!(request["tools"].is_null() || request["tools"] == json!([]));
        assert!(
            prompt.contains(LEAF_LABEL) && prompt.contains(LEAF_RESULT),
            "{prompt}"
        );
        (Phase::Synthesize, None)
    } else if structured {
        assert_eq!(model, EXECUTOR);
        (
            Phase::Prepare,
            Some(
                json!({"label":PREPARED_LABEL,"objective":format!("<p><strong>{PREPARED_CONTEXT}"),"write_targets":[]}),
            ),
        )
    } else {
        assert_eq!(model, EXECUTOR);
        assert!(
            request["tools"]
                .as_array()
                .into_iter()
                .flatten()
                .all(|tool| tool["name"]
                    .as_str()
                    .is_some_and(|name| name.starts_with("mcp__galaris__")))
        );
        if prompt.contains(LEAF_DEMAND) {
            (Phase::Leaf, None)
        } else {
            assert_objective(prompt, fixture.held);
            if prompt.contains(clarification::DEMAND) {
                assert!(prompt.contains(clarification::FIRST_ANSWER));
                assert!(prompt.contains(clarification::FINAL_ANSWER));
            }
            (Phase::Execute, None)
        }
    };
    let step = {
        let mut calls = fixture.calls.lock().unwrap();
        calls.push(phase);
        calls.len() as u64
    };
    if phase == Phase::Peer || (phase == Phase::Execute && peer.is_some()) {
        fixture.started.add_permits(1);
        fixture.release.acquire().await.unwrap().forget();
    }
    let (block, delta, reason) = if let Some(fields) = fields {
        let tool = match phase {
            Phase::Plan | Phase::Prepare => "final_result",
            Phase::Directory => "mcp__galaris__agent_list",
            Phase::Delegate if peer.is_some_and(|(_, _, dialogue)| dialogue) => {
                "mcp__galaris__messenger_send_message_to_user"
            }
            Phase::Delegate => "mcp__galaris__work_run",
            _ => panic!("unexpected tool in {phase:?}"),
        };
        (
            json!({"type":"tool_use","id":format!("toolu_work_{step}"),"name":tool,"input":{}}),
            json!({"type":"input_json_delta","partial_json":fields.to_string()}),
            "tool_use",
        )
    } else {
        let text = match phase {
            Phase::Peer => delegation::CONTRIBUTION,
            Phase::Leaf => LEAF_RESULT,
            Phase::Synthesize => SYNTHESIS,
            _ => ANSWER,
        };
        (
            json!({"type":"text","text":""}),
            json!({"type":"text_delta","text":text}),
            "end_turn",
        )
    };
    let output = if phase == Phase::Synthesize { 2 } else { 3 };
    message(model, step, block, delta, reason, (7, output))
}

/// Publication can be replayed after the driver handoff. The stored
/// inference authority must still match the exact Work and attempt.
pub(super) async fn verify_notice(pool: &PgPool, result: &CompletedWork) {
    let mut tx = pool.begin().await.unwrap();
    let link: Uuid = sqlx::query_scalar("SELECT id FROM conversation_work_links WHERE work_id=$1")
        .bind(result.work)
        .fetch_one(&mut *tx)
        .await
        .unwrap();
    let expected = Some(result.notice);
    assert_eq!(
        work_notifications::publish_terminal_work_in(&mut tx, link)
            .await
            .unwrap(),
        expected
    );
    // Previous releases froze the standard claim with the dispatcher's
    // driver and only selected Claude on handoff.
    let historical = sqlx::query("UPDATE work_attempts
        SET data=jsonb_set(data,'{native_text,dispatch,executor_claim,driver}',to_jsonb('internal'::text))
        WHERE work_id=$1 AND phase='CREATE' AND data ? 'native_text'")
        .bind(result.work).execute(&mut *tx).await.unwrap();
    assert_eq!(historical.rows_affected(), 1);
    assert_eq!(
        work_notifications::publish_terminal_work_in(&mut tx, link)
            .await
            .unwrap(),
        expected
    );
    let mismatch = sqlx::query("UPDATE llm_inferences i
         SET authority=jsonb_set(i.authority,'{origin_claim,lease_token}',to_jsonb(gen_random_uuid()))
         FROM work_attempts a WHERE a.work_id=$1 AND a.phase='DISPATCH'
           AND a.data#>'{native_text,inference_id}'=to_jsonb(i.id) AND i.authority->'manual_driver'='true'")
        .bind(result.work).execute(&mut *tx).await.unwrap();
    assert_eq!(mismatch.rows_affected(), 1);
    assert_eq!(
        work_notifications::publish_terminal_work_in(&mut tx, link)
            .await
            .unwrap(),
        None
    );
    tx.rollback().await.unwrap();
}
