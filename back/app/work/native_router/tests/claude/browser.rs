use super::*;

#[tokio::test]
#[ignore = "requires disposable PostgreSQL, the browser executor and the pinned Claude Agent executable"]
async fn postgres_work_official_claude_recovers_before_browser_approval() {
    crate::core::tls::install_default();
    run_forced_claude_work("standard", Journey::Browser).await;
}

pub(super) async fn serve(Json(request): Json<Value>) -> impl IntoResponse {
    let results: Vec<_> = request["messages"].as_array().unwrap().iter()
        .filter_map(|m| m["content"].as_array()).flatten()
        .filter(|b| b["type"] == "tool_result").collect();
    match results.as_slice() {
        [] => tool_response(&request, 0, "browser_navigate", json!({
            "session_id":"00000000-0000-4000-8000-000000000123",
            "url":"https://private-destination.invalid/"
        })),
        [result] => {
            assert_eq!(result["is_error"], true);
            assert!(result["content"].to_string().contains("session_not_found"));
            tool_response(&request, 1, "", json!({}))
        }
        _ => panic!("The stale browser action was replayed"),
    }
}

pub(super) async fn journey(pool: &PgPool, client: &reqwest::Client, base: &str, agent: i32, token: &str) {
    sqlx::query("INSERT INTO connections(agent_id,service_id,active)
        SELECT $1,id,true FROM services WHERE code IN ('work','browser')")
        .bind(agent).execute(pool).await.unwrap();
    let work = launch(client, base, agent, token, PROMPT).await;
    let full = terminal_work(client, &format!("{base}/{work}"), token).await;
    assert_eq!(full["status"], "SUCCESS", "{full}");
    let approvals: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM service_action_authorizations WHERE agent_id=$1")
        .bind(agent).fetch_one(pool).await.unwrap();
    assert_eq!(approvals, 0);
    let incidents: Vec<(String, Value)> = sqlx::query_as(
        "SELECT i.error_code,t.payload FROM failure_incidents i
         JOIN failure_incident_traces t ON t.incident_id=i.id
         WHERE i.work_id=$1 AND i.kind='tool' AND i.tool_name='browser_navigate'")
        .bind(work).fetch_all(pool).await.unwrap();
    assert_eq!(incidents.len(), 1);
    assert_eq!(incidents[0].0, "session_not_found");
    assert!(!incidents[0].1.to_string().contains("private-destination"));
}
