//! Chat and dispatch use the low-cost Rig provider. The admitted EXEC model
//! is served over the Anthropic protocol through the real loopback gateway.
use super::*;
use crate::app::llm::embedded_anthropic::fixture::message;
use axum::http::HeaderMap;

// Rig derives the required output limit from its model catalogue when
// the child or the synthesis runs as a text-only turn.
const EXECUTOR: &str = "claude-sonnet-4-6";
const SECRET: &str = "synthetic-chat-work-provider";

pub(super) async fn configure(pool: &PgPool, source: &Source, endpoint: &str, key: &Encryption) {
    let rows = sqlx::query(
        "WITH executor AS (
            INSERT INTO public.llm_providers(name,catalog_code,base_url,api_key,max_concurrent_calls)
            VALUES($1,'anthropic-api',$2,$3,2) RETURNING id
         ) UPDATE public.llms SET llm_provider_id=executor.id,llm_name=$5 FROM executor WHERE llms.id=$4",
    )
    .bind(format!("Synthetic Chat executor {}", source.room))
    .bind(endpoint)
    .bind(key.encrypt(SECRET))
    .bind(source.model)
    .bind(EXECUTOR)
    .execute(pool).await.unwrap();
    assert_eq!(rows.rows_affected(), 1);
}

pub(super) fn assert_objective(prompt: &str, held: bool) {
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
    assert_eq!(request["model"], EXECUTOR);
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
        last.as_str()
            .or_else(|| {
                last.as_array()?
                    .iter()
                    .rev()
                    .filter_map(|b| b["text"].as_str())
                    .find(|t| !t.starts_with("<system-reminder>"))
            })
            .expect("Work objective")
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
    } else {
        assert_objective(prompt, fixture.held);
        (Phase::Execute, None)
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
            Phase::Directory => "agent_list",
            Phase::Delegate if peer.is_some_and(|(_, _, dialogue)| dialogue) => {
                "messenger_send_message_to_user"
            }
            Phase::Delegate => "work_run",
            _ => panic!("unexpected tool in {phase:?}"),
        };
        (
            json!({"type":"tool_use","id":format!("toolu_work_{step}"),"name":format!("mcp__galaris__{tool}"),"input":{}}),
            json!({"type":"input_json_delta","partial_json":fields.to_string()}),
            "tool_use",
        )
    } else {
        let text = if phase == Phase::Peer {
            delegation::CONTRIBUTION
        } else {
            ANSWER
        };
        (
            json!({"type":"text","text":""}),
            json!({"type":"text_delta","text":text}),
            "end_turn",
        )
    };
    message(EXECUTOR, step, block, delta, reason, (7, 3))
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
