use super::*;

#[tokio::test]
#[ignore = "requires synchronized disposable PostgreSQL and the pinned Claude Agent executable"]
async fn postgres_work_official_claude_pause_restores_committed_tools() {
    crate::core::tls::install_default();
    run_forced_claude_work("standard", Journey::Pause).await;
}

pub(super) async fn serve(
    State((calls, skill)): State<(Arc<AtomicUsize>, Arc<std::sync::Mutex<String>>)>,
    Json(request): Json<Value>,
) -> impl IntoResponse {
    let turn = calls.fetch_add(1, Ordering::SeqCst);
    let messages = request["messages"].as_array().unwrap();
    assert!(request["messages"].to_string().contains(PROMPT));
    let results = messages.iter().filter_map(|m| m["content"].as_array()).flatten()
        .filter(|b| b["type"] == "tool_result").collect::<Vec<_>>();
    assert_eq!(results.len(), turn / 2);
    for (index, result) in results.iter().enumerate() {
        assert_eq!(result["tool_use_id"], format!("toolu_cmd_{}", 1 + 2 * index));
        assert_ne!(result["is_error"], true);
    }
    if turn >= 2 {
        assert!(results[0]["content"].to_string().contains("Private amber marker"));
    }
    match turn {
        0 | 2 | 4 | 6 => {
            tokio::time::sleep(Duration::from_secs(60)).await;
            tool_response(&request, turn as u64, "", json!({}))
        }
        1 => tool_response(&request, 1, "skill_read", json!({"skill_id": skill.lock().unwrap().parse::<i32>().unwrap()})),
        3 => tool_response(&request, 3, "memory_remember", json!({"fact":{"predicate":"favorite_color","value":"Amber"}})),
        5 => tool_response(&request, 5, "team_list", json!({"limit":1})),
        7 => tool_response(&request, 7, "", json!({})),
        _ => panic!("unexpected generation"),
    }
}

async fn wait(pool: &sqlx::PgPool, work: Uuid, ready: impl Fn(&str) -> bool) {
    for _ in 0..300 {
        let status: String = sqlx::query_scalar("SELECT status::text FROM public.work WHERE id=$1")
            .bind(work).fetch_one(pool).await.unwrap();
        if ready(&status) {
            return;
        }
        assert!(!matches!(status.as_str(), "ERROR" | "SUCCESS"), "{status} {work}");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    panic!("Work {work} did not reach expected state");
}

pub(super) async fn park(
    pool: &sqlx::PgPool, client: &reqwest::Client, url: &str, bearer: &str,
    work: Uuid, calls: &AtomicUsize, turn: usize,
) {
    wait(pool, work, |_| calls.load(Ordering::SeqCst) == turn).await;
    let held = response(client.post(format!("{url}/pause")).bearer_auth(bearer), StatusCode::OK).await;
    assert_eq!(held["paused"], true);
    wait(pool, work, |status| status == "DISPATCH").await;
    assert!(sqlx::query_scalar::<_, bool>("SELECT paused AND lease_token IS NULL FROM public.work WHERE id=$1")
        .bind(work).fetch_one(pool).await.unwrap());
}

pub(super) async fn remember_team_list(
    pool: &sqlx::PgPool, client: &reqwest::Client, base: &str, bearer: &str, work: Uuid,
) {
    let approvals = base.replace("/work", "/services/action-authorizations");
    for _ in 0..300 {
        let id = sqlx::query_scalar::<_, Uuid>(
            "SELECT id FROM service_action_authorizations WHERE context_key=$1
             AND capability_name='team_list' AND status='pending'",
        ).bind(format!("work:{work}")).fetch_optional(pool).await.unwrap();
        if let Some(id) = id {
            let answer = response(
                client.post(format!("{approvals}/{id}/answer")).bearer_auth(bearer)
                    .header(CONTENT_TYPE, "application/json")
                    .body(json!({"approved":true,"remember":true}).to_string()),
                StatusCode::OK,
            ).await;
            assert_eq!(answer["accepted"], true);
            return;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    panic!("Missing team approval for {work}");
}

pub(super) async fn finish(pool: &sqlx::PgPool, work: Uuid, calls: &AtomicUsize) {
    wait(pool, work, |status| status == "SUCCESS").await;
    assert_eq!(calls.load(Ordering::SeqCst), 8);
    let counts: (i64,i64,i64,i64) = sqlx::query_as(
        "SELECT count(*),count(DISTINCT agent_run_id),count(DISTINCT agent_id),
         count(*) FILTER(WHERE tool_calls#>>'{0,name}'='memory_remember')
         FROM public.llm_calls WHERE work_id=$1 AND purpose='agent.exec'")
        .bind(work).fetch_one(pool).await.unwrap();
    assert_eq!(counts, (8,1,1,1));
    let (writes, attempts, limits, cost): (i64, i64, i64, f64) = sqlx::query_as(
        "SELECT (SELECT count(*) FROM public.memory_items WHERE owner_agent_id=w.agent_id),
                count(*),count(DISTINCT a.data#>'{agent_run,request_limit}'),w.cost::float8
         FROM public.work w JOIN public.work_attempts a ON a.work_id=w.id
         WHERE w.id=$1 AND a.phase='DISPATCH' GROUP BY w.id")
        .bind(work).fetch_one(pool).await.unwrap();
    assert_eq!((writes, attempts, limits), (1, 5, 1));
    assert!((cost - 4.0 * 0.000034).abs() < 1e-10);
}
