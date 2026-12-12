use super::*;

pub(super) async fn exercise(
    pool: &PgPool,
    client: &Client,
    url: &str,
    token: &str,
    agent: i32,
    created: &Value,
    session: &str,
    approvals: &str,
) -> Result<(), sqlx::Error> {
    let id = Uuid::new_v4();
    let occurrence = Uuid::new_v4();
    let event = Uuid::new_v4();
    sqlx::query("INSERT INTO public.process_runs(id,process_id,launcher_agent_id,engine_code,correlation_id,callback_token,status,launch_snapshot,engine_metadata)
 SELECT $1,id,$2,'galaris',$3,'synthetic-only','waiting','{}',$5 FROM public.process_definitions WHERE code=$4")
 .bind(id).bind(agent).bind(id.to_string()).bind(created.as_str().unwrap()).bind(json!({"native":{"status":"waiting","wait_refresh_at":"future"}})).execute(pool).await?;
    let wait = json!({"node_key":"catch","name":"received","correlation":"matched","flow":null});
    sqlx::query("INSERT INTO public.process_node_runs(id,run_id,node_key,occurrence,status,context) VALUES($1,$2,'catch','one','waiting',$3)")
 .bind(occurrence).bind(id).bind(json!({"pending_waits":[wait]})).execute(pool).await?;
    let call = |correlation: &str, meta: Value| {
        legacy(
            client,
            url,
            token,
            "tools/call",
            json!({"name":"process_run_signal","arguments":{"run_id":id,"event_id":event,"name":"received","correlation":correlation},"_meta":meta}),
        )
    };
    let denied = response(call("other", json!({})), StatusCode::OK).await;
    assert_eq!(denied["result"]["isError"], true);
    assert!(denied["result"]["_meta"]["galaris.authorization/v1"].is_null());
    let proposal = response(call("matched", json!({})), StatusCode::OK).await;
    let meta = &proposal["result"]["_meta"];
    assert_eq!(
        meta["galaris.authorization/v1"]["status"], "pending",
        "{proposal}"
    );
    let ticket: Uuid =
        serde_json::from_value(meta["galaris.authorization/v1"]["request_id"].clone()).unwrap();
    let pending: bool = sqlx::query_scalar(
        "SELECT context ? 'wake_receipt' FROM public.process_node_runs WHERE id=$1",
    )
    .bind(occurrence)
    .fetch_one(pool)
    .await?;
    assert!(!pending);
    assert_eq!(
        response(
            client
                .post(format!("{approvals}/{ticket}/answer"))
                .bearer_auth(session)
                .json(&json!({"approved":true})),
            StatusCode::OK
        )
        .await["accepted"],
        true
    );
    let done = response(call("matched", meta.clone()), StatusCode::OK).await;
    assert_eq!(
        done["result"]["structuredContent"],
        json!({"run_id":id,"occurrence_id":occurrence,"node_key":"catch"}),
        "{done}"
    );
    assert_eq!(
        response(call("matched", meta.clone()), StatusCode::OK).await["result"],
        done["result"]
    );
    let wake: Value = sqlx::query_scalar(
        "SELECT context->'wake_receipt' FROM public.process_node_runs WHERE id=$1",
    )
    .bind(occurrence)
    .fetch_one(pool)
    .await?;
    assert_eq!(wake["kind"], "event");
    assert_eq!(
        wake["event"],
        json!({"event_id":event,"name":"received","correlation":"matched"})
    );
    let count:i64=sqlx::query_scalar("SELECT count(*) FROM public.process_run_events WHERE run_id=$1 AND event_type='run.signal.received'").bind(id).fetch_one(pool).await?;
    assert_eq!(count, 1);
    sqlx::query("DELETE FROM public.process_runs WHERE id=$1")
        .bind(id)
        .execute(pool)
        .await?;
    Ok(())
}
