use super::*;

pub(super) const ANSWER: &str = "Actualisez la liste des équipes avant de demander ses membres.";
const TEAM_NOT_FOUND: &str = "Team not found; refresh team_list and select a current team ID";

#[tokio::test]
#[ignore = "requires synchronized disposable PostgreSQL and the pinned Claude Agent executable"]
async fn postgres_agent_official_claude_deep_handles_a_team_deleted_before_members() {
    exercise_directory(Scenario::TeamDisappears).await;
}

#[tokio::test]
#[ignore = "requires synchronized disposable PostgreSQL and the pinned Claude Agent executable"]
async fn postgres_claude_deep_native_missing_team_with_skills() {
    exercise_directory(Scenario::MixedTeamDisappears).await;
}

pub(super) async fn qualify(
    pool: &PgPool,
    room: &Room,
    encryption: &Encryption,
    probe: &Probe,
    mixed: bool,
) {
    let store = InferenceStore::new(pool.clone());
    let (deep, anchor) = room.deep(pool, DeepDriver::ClaudeEmbedded).await;
    let deep = enqueue(
        pool,
        &store,
        room,
        encryption,
        deep,
        "Trouve une équipe et ses membres.",
    )
    .await;
    assert_reply(pool, &store, &deep, anchor, ANSWER, (3, 2), probe).await;

    let (checkpoint, uses) = evidence(pool, &deep).await;
    assert_eq!(uses, 2);
    let sealed = checkpoint.expect("the shared budget has two durable tool receipts");
    let snapshot = Checkpoint::read_encrypted(
        &sealed,
        encryption,
        deep.driver.code(),
        &deep.submission_id.to_string(),
    )
    .unwrap()
    .into_value();
    let effects = snapshot["data"]["rust_effect_journal"]["effects"]
        .as_array()
        .unwrap();
    assert_eq!(effects.len(), 2);
    let list = effects
        .iter()
        .find(|value| value["tool_call_id"] == LIST_CALL)
        .unwrap();
    assert_eq!(list["tool_name"], "team_list");
    assert_eq!(list["status"], "completed");
    let members = effects
        .iter()
        .find(|value| value["tool_call_id"] == MEMBERS_CALL)
        .unwrap();
    assert_eq!(members["tool_name"], "team_members");
    assert_eq!(members["status"], "completed");
    if mixed {
        let receipt = &members["receipt"]["native"];
        assert_eq!(receipt["rejected"], true);
        assert_eq!(receipt["content"], TEAM_NOT_FOUND);
        let requests = probe.requests.lock().unwrap();
        assert_eq!(requests.len(), 3);
        assert!(
            requests[0]["tools"]
                .as_array()
                .unwrap()
                .iter()
                .any(|d| d["name"] == "mcp__galaris__skill_galaris_read_file")
        );
        let error = requests[2]["messages"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|m| m["content"].as_array())
            .flatten()
            .find(|block| block["type"] == "tool_result" && block["tool_use_id"] == MEMBERS_CALL)
            .unwrap();
        assert_eq!(error["is_error"], true);
        assert!(error["content"].to_string().contains(TEAM_NOT_FOUND));
        return;
    }
    let receipt = members["receipt"].as_object().unwrap();
    assert_eq!(receipt.len(), 2);
    assert!(receipt["binding"].is_object());
    assert_eq!(receipt["error"], "team_not_found");

    let logical = store.read(deep.lease_token).await.unwrap();
    let result = logical.attempts[0].result.as_ref().unwrap();
    let messages = result["messages"].as_array().unwrap();
    let member_events: Vec<_> = messages
        .iter()
        .filter(|message| {
            message["type"] == "tool" && message["tool_call_external_id"] == MEMBERS_CALL
        })
        .collect();
    assert_eq!(member_events.len(), 1);
    let event = member_events[0];
    assert_eq!(event["tool_name"], "team_members");
    assert_eq!(
        event["tool_arguments"],
        json!({"team_id":probe.team_id,"kind":"user","limit":1})
    );
    assert_eq!(event["success"], false);
    assert_eq!(event["content"], TEAM_NOT_FOUND);
    assert!(event["tool_result"].is_null());

    let (deleted, no_tape, calls, approvals): (bool, bool, i64, i64) = sqlx::query_as(
        "SELECT EXISTS (SELECT FROM public.agent_groups WHERE id=$1 AND deleted_at IS NOT NULL),
                native_history IS NULL,
                (SELECT count(*) FROM public.llm_calls WHERE deep_session_id=$2 AND deep_submission_id=$3),
                (SELECT count(*) FROM public.service_action_authorizations WHERE context_key=$4)
         FROM public.deep_sessions WHERE id=$2",
    )
    .bind(probe.team_id)
    .bind(deep.session_id)
    .bind(deep.submission_id)
    .bind(format!("deep:{}:submission:{}", deep.session_id, deep.submission_id))
    .fetch_one(pool)
    .await
    .unwrap();
    assert_eq!((deleted, no_tape, calls, approvals), (true, true, 3, 0));

    let requests = probe.requests.lock().unwrap();
    assert_eq!(requests.len(), 3);
    assert_tools(&requests[0], &[WIRE_NAME, MEMBERS]);
    let list: Value = serde_json::from_str(result_text(&requests[1], LIST_CALL).unwrap()).unwrap();
    assert_eq!(list["items"][0]["id"], probe.team_id);
    let errors: Vec<_> = requests[2]["messages"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|message| message["content"].as_array())
        .flatten()
        .filter(|block| block["type"] == "tool_result" && block["tool_use_id"] == MEMBERS_CALL)
        .collect();
    assert_eq!(errors.len(), 1);
    assert_eq!(errors[0]["is_error"], true);
    let content = &errors[0]["content"];
    assert!(
        content == TEAM_NOT_FOUND || content == &json!([{"type":"text","text":TEAM_NOT_FOUND}]),
        "the provider may receive only the exact sealed TeamNotFound message"
    );
    assert!(!requests[2]["messages"].to_string().contains(HUMAN_NAME));
    assert!(!requests[2]["messages"].to_string().contains(PRIVATE_EMAIL));
}
