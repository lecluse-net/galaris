//! Exercise the real Claude MCP bridge. Script only the model's tool choices.
use super::*;
use std::sync::Mutex;

#[tokio::test]
#[ignore = "requires synchronized disposable PostgreSQL and the pinned Claude Agent executable"]
async fn postgres_work_official_claude_schedules_a_private_deadline() {
    crate::core::tls::install_default();
    run_forced_claude_work("standard", Journey::Calendar).await;
}

pub(super) async fn serve(
    State(slot): State<Arc<Mutex<String>>>,
    Json(request): Json<Value>,
) -> impl IntoResponse {
    let mut slot = slot.lock().unwrap();
    let mut state: Value = serde_json::from_str(&slot).unwrap();
    let step = state["step"].as_u64().unwrap();
    let year = state["year"].as_i64().unwrap();
    let previous = || {
        // The CLI can append a progress reminder after the latest tool result.
        let last = request["messages"]
            .as_array()
            .unwrap()
            .iter()
            .rfind(|message| message["role"] != "system")
            .unwrap();
        assert_eq!(last["role"], "user");
        let result = last["content"]
            .as_array()
            .unwrap()
            .iter()
            .find(|part| part["type"] == "tool_result")
            .unwrap();
        assert_eq!(result["tool_use_id"], format!("toolu_cmd_{}", step - 1));
        assert_ne!(result["is_error"], true, "{result}");
        let body = &result["content"];
        serde_json::from_str::<Value>(body.as_str().or_else(|| body[0]["text"].as_str()).unwrap())
            .unwrap()
    };
    let (tool, args) = match step {
        0 => ("calendar_list", json!({})),
        1 => {
            let list = previous();
            let feed = list
                .as_array()
                .unwrap()
                .iter()
                .find(|f| f["personal"] == true)
                .unwrap();
            assert_eq!(feed["actions_enabled"], true);
            state["feed"] = feed["id"].clone();
            (
                "calendar_create_event",
                json!({
                    "calendar_id":feed["id"], "summary":"Synthetic draft due", "uid":"synthetic-draft",
                    "start":format!("{year}-01-15T10:00:00+01:00"), "end":format!("{year}-01-15T10:15:00+01:00"),
                    "timezone_name":"Europe/Paris", "reminder_minutes_before":2880
                }),
            )
        }
        2 => {
            let event = previous();
            assert_eq!(event["next_reminder_at"], format!("{year}-01-13T09:00:00Z"));
            (
                "calendar_action_set",
                json!({
                    "calendar_id":state["feed"],"uid":event["uid"],"offset_minutes":-1440,
                    "instructions":"Ask the owner privately if the draft is ready."
                }),
            )
        }
        3 => {
            assert_eq!(previous()["next_trigger_at"], format!("{year}-01-14T09:00:00Z"));
            ("calendar_create_event", json!({
                "calendar_id":state["feed"],"summary":"Minimal event",
                "start":format!("{year}-01-21T09:00:00Z"),"end":format!("{year}-01-21T10:00:00Z")
            }))
        }
        4 => {
            let created = previous();
            assert_eq!(created["calendar_id"], state["feed"]);
            assert!(created["uid"].as_str().is_some_and(|id| !id.is_empty()));
            state["uid"] = created["uid"].clone();
            ("calendar_update_event", json!({
                "calendar_id":state["feed"],"uid":created["uid"],
                "expected_revision":created["revision"],"summary":"Revised event"
            }))
        }
        5 => {
            let updated = previous();
            assert_eq!(updated["uid"], state["uid"]);
            assert_eq!(updated["revision"], 2);
            ("", json!({}))
        }
        _ => panic!("Unexpected additional call for one deadline"),
    };
    state["step"] = json!(step + 1);
    *slot = state.to_string();
    tool_response(&request, step, tool, args)
}

pub(super) async fn journey(
    pool: &PgPool,
    client: &reqwest::Client,
    base: &str,
    agent: i32,
    token: &str,
    slot: Arc<Mutex<String>>,
) {
    sqlx::query(
        "WITH account AS (
            INSERT INTO connections(service_id,agent_id,active)
            SELECT id,$1,true FROM services WHERE code='calendar' RETURNING id)
         INSERT INTO connection_function_state(connection_id,function_name,enabled,state)
         SELECT id,op,true,'enabled' FROM account
         CROSS JOIN unnest(ARRAY['calendar_action_set','calendar_update_event']) op",
    )
    .bind(agent)
    .execute(pool)
    .await
    .unwrap();
    // Another Work is reading the catalogue during first-time initialization.
    let mut reader = pool.begin().await.unwrap();
    let account: i32 = sqlx::query_scalar(
        "SELECT id FROM connections WHERE agent_id=$1
         AND service_id=(SELECT id FROM services WHERE code='calendar') FOR SHARE",
    ).bind(agent).fetch_one(&mut *reader).await.unwrap();
    let year = chrono::Datelike::year(&Utc::now()) + 1;
    *slot.lock().unwrap() = json!({"step":0,"year":year}).to_string();
    let work = launch(
        client, base, agent, token,
        &format!("My draft is due January 15 {year} at 10:00 Paris time. Remind me privately two days before and follow up the day before."),
    ).await;
    tokio::time::timeout(Duration::from_secs(40), async {
        let mut reader = Some(reader);
        loop {
            if reader.is_some() && sqlx::query_scalar::<_, bool>(
                "SELECT EXISTS(SELECT FROM calendar_feeds WHERE connection_id=$1 AND is_default AND deleted_at IS NULL)",
            ).bind(account).fetch_one(pool).await.unwrap() {
                reader.take().unwrap().rollback().await.unwrap();
            }
            let full = response(
                client.get(format!("{base}/{work}/full")).bearer_auth(token),
                StatusCode::OK,
            )
            .await;
            if matches!(full["status"].as_str(), Some("SUCCESS" | "ERROR")) {
                assert_eq!(full["status"], "SUCCESS", "{full}");
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    })
    .await
    .unwrap();
    let state: Value = serde_json::from_str(&slot.lock().unwrap()).unwrap();
    assert_eq!(sqlx::query_scalar::<_, i64>(
        "SELECT count(*) FROM calendar_feeds WHERE connection_id=$1 AND is_default AND deleted_at IS NULL",
    ).bind(account).fetch_one(pool).await.unwrap(), 1);
    assert_eq!(state["step"], 6);
    let versions: Vec<i32> = sqlx::query_scalar(
        "SELECT revision FROM calendar_events WHERE calendar_id=$1 AND uid=$2 AND deleted_at IS NULL",
    ).bind(state["feed"].as_i64().unwrap() as i32).bind(state["uid"].as_str().unwrap())
        .fetch_all(pool).await.unwrap();
    assert_eq!(versions, [2]);
    let rows: Vec<(String, bool)> = sqlx::query_as(
        "SELECT t.status, t.occurrence_at<e.start_at FROM calendar_triggers t
         JOIN calendar_events e ON e.id=t.event_id
         WHERE e.calendar_id=$1 AND e.uid='synthetic-draft' AND t.status<>'cancelled'",
    )
    .bind(state["feed"].as_i64().unwrap() as i32)
    .fetch_all(pool)
    .await
    .unwrap();
    assert_eq!(rows, vec![("scheduled".into(), true); 2]);
}
