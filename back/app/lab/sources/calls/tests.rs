use super::*;
use crate::app::lab::routes::tests::{reader, serve};

#[tokio::test]
#[ignore = "requires synchronized disposable PostgreSQL"]
async fn postgres_lab_call_candidates_filter_history_and_refresh_manager_scope()
-> Result<(), Box<dyn std::error::Error>> {
    let pool =
        sqlx::PgPool::connect(&std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL")?).await?;
    assert_eq!(
        sqlx::query_scalar::<_, String>("SELECT current_database()")
            .fetch_one(&pool)
            .await?,
        "rust_test"
    );
    let (own, assignment) = reader(&pool, "PLANNER_EVALUATION_ACCESS").await;
    let (peer, peer_assignment) = reader(&pool, "PLANNER_EVALUATION_EDIT").await;
    let [work, direct, linked, foreign, goal, reflection] = std::array::from_fn(|_| Uuid::new_v4());
    let agent:i32=sqlx::query_scalar("WITH t AS (INSERT INTO titles(label,gender) VALUES('Synthetic','N') RETURNING id)
        INSERT INTO agents(user_id,title_id,code,first_name,last_name)
        SELECT a.user_id,t.id,$2,'Synthetic','Picker' FROM assignments a CROSS JOIN t WHERE a.id=$1 RETURNING id")
        .bind(assignment).bind(format!("pick-{}",work.simple())).fetch_one(&pool).await?;
    sqlx::query("INSERT INTO work(id,agent_id,label,status,ai,cost) VALUES($1,$2,'Sample report','SUCCESS',true,0)")
        .bind(work).bind(agent).execute(&pool).await?;
    let planner = "You are the Planner. You receive an objective";
    let legacy = "You are the post-work evaluator for a long-running Goal";
    let reflect =
        "You produce cautious, reusable lessons from a bounded Work outcome evidence object";
    let plan = json!([{"arguments":{"brief":{"objective":"Prepare report"},"steps":[]}},{"arguments":"invalid"}]);
    let query = format!("reference-{work}");
    let long = format!("Split\n  words   {}", "é".repeat(312));
    let samples = [
        (
            Uuid::new_v4(),
            None,
            Some(agent),
            planner,
            "Corrupt",
            "not JSON",
            plan.clone(),
        ),
        (
            direct,
            None,
            Some(agent),
            planner,
            long.as_str(),
            "",
            plan.clone(),
        ),
        (
            linked,
            Some(work),
            None,
            planner,
            "Earlier request",
            "",
            plan.clone(),
        ),
        (foreign, None, None, planner, "Unassigned", "", plan),
        (
            goal,
            None,
            Some(agent),
            legacy,
            "Goal prompt",
            r#"{"action":"REVIEW"}"#,
            json!([]),
        ),
        (
            Uuid::new_v4(),
            None,
            Some(agent),
            legacy,
            "Invalid action",
            r#"{"action":"OTHER"}"#,
            json!([]),
        ),
        (
            reflection,
            None,
            Some(agent),
            reflect,
            r#"{"terminal_status":"completed"}"#,
            "{}",
            json!([]),
        ),
        (
            Uuid::new_v4(),
            None,
            Some(agent),
            reflect,
            "Not a JSON prompt",
            "{}",
            json!([]),
        ),
    ];
    for (n, (call, work_id, direct_agent, system, prompt, response, tools)) in
        samples.into_iter().enumerate()
    {
        sqlx::query("INSERT INTO llm_calls(id,agent_id,work_id,started_at,created_at,updated_at,status,provider_name,
            effective_model,requested_model,stream,request_messages,prompt,system_prompt,response_text,
            reasoning,tool_calls,usage,input_tokens,output_tokens,total_tokens,cache_read_tokens,
            cache_write_tokens,reasoning_tokens,duration)
            VALUES($1,$2,$3,now(),now()-make_interval(mins=>$4),now(),'completed','local',$5,$6,false,
                '[]',$7,$8,$9,'private-reason',$10,'{}',0,0,0,0,0,0,0)")
        .bind(call).bind(direct_agent).bind(work_id).bind(n as i32)
        .bind(if call==linked {"effective-model"}else{""}).bind(&query)
        .bind(prompt).bind(system).bind(response).bind(tools).execute(&pool).await?;
    }
    let (base, shutdown, server) = serve(&pool).await;
    let client = reqwest::Client::builder().no_proxy().build()?;
    let get = |key: &str, token: &str, limit: i32| {
        client
            .get(format!(
                "{base}/{key}/candidates?search=%20{query}%20&limit={limit}"
            ))
            .bearer_auth(token)
            .send()
    };
    assert_eq!(
        get("goal_tracking", &own, 50).await?.status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        get("planner", &own, 501).await?.status(),
        StatusCode::UNPROCESSABLE_ENTITY
    );
    let list = get("planner", &own, 50)
        .await?
        .error_for_status()?
        .json::<Vec<Value>>()
        .await?;
    assert_eq!(list.len(), 2);
    assert_eq!(list[0]["source_kind"], "llm_call");
    assert_eq!(list[0]["source_id"], json!(direct));
    assert_eq!(list[0]["call_id"], json!(direct));
    assert_eq!(list[0]["model"], query);
    assert!(list[0]["label"].as_str().unwrap().starts_with("planner · "));
    assert_eq!(
        list[0]["input_preview"],
        format!("Split words {}", "é".repeat(288))
    );
    assert_eq!(list[1]["label"], "Sample report");
    assert_eq!(list[1]["work_id"], json!(work));
    assert_eq!(list[1]["model"], "effective-model");
    assert!(!json!(list).to_string().contains("private-reason"));
    assert_eq!(
        get("planner", &own, 1).await?.json::<Value>().await?,
        json!([list[0]])
    );
    assert_eq!(
        get("planner", &peer, 50).await?.json::<Value>().await?,
        json!([])
    );
    sqlx::query("INSERT INTO role_privileges(role_id,privilege_id)
        SELECT a.role_id,p.id FROM assignments a CROSS JOIN privileges p
        WHERE (a.id=$1 AND p.code='AGENT_MANAGE_ALL') OR
        (a.id=$2 AND p.code IN ('GOAL_TRACKING_EVALUATION_EDIT','OUTCOME_REFLECTION_EVALUATION_ACCESS'))")
        .bind(peer_assignment).bind(assignment).execute(&pool).await?;
    let global = get("planner", &peer, 50)
        .await?
        .error_for_status()?
        .json::<Vec<Value>>()
        .await?;
    assert_eq!(global.len(), 3);
    assert_eq!(global[2]["call_id"], json!(foreign));
    sqlx::query("DELETE FROM role_privileges g USING assignments a,privileges p
        WHERE a.id=$1 AND a.role_id=g.role_id AND p.id=g.privilege_id AND p.code='AGENT_MANAGE_ALL'")
        .bind(peer_assignment).execute(&pool).await?;
    assert_eq!(
        get("planner", &peer, 50).await?.json::<Value>().await?,
        json!([])
    );
    for (key, id) in [("goal_tracking", goal), ("outcome_reflection", reflection)] {
        let calls = get(key, &own, 50)
            .await?
            .error_for_status()?
            .json::<Vec<Value>>()
            .await?;
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0]["call_id"], json!(id));
    }
    shutdown.cancel();
    server.await?;
    Ok(())
}
