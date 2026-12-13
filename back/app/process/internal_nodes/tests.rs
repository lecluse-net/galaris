use super::*;

pub(in crate::app::process) async fn verify(
    pool: &sqlx::PgPool,
    client: &reqwest::Client,
    base: &str,
    [parent, private, shared]: [Uuid; 3],
    agent: i32,
    [owner, reader, denied]: [&str; 3],
) {
    let node = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO public.process_node_runs
            (id,run_id,node_key,occurrence,status,context,output,started_at)
         VALUES ($1,$2,'nested','nested[3]','waiting',$3,$4,'2026-03-10T01:02:03.123Z')",
    )
    .bind(node)
    .bind(parent)
    .bind(json!({"body_path":["branch"],"loop":{"index":3},"foreach_index":10,"private":true}))
    .bind(json!({"ok":true}))
    .execute(pool)
    .await
    .unwrap();
    let get = |run: Uuid, token: &str, query: &str| {
        client
            .get(format!("{base}/internal/runs/{run}/nodes/{node}?{query}"))
            .bearer_auth(token)
            .send()
    };
    assert_eq!(
        get(parent, denied, "").await.unwrap().status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        get(private, reader, "").await.unwrap().status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        get(shared, owner, "").await.unwrap().status(),
        StatusCode::NOT_FOUND
    );
    let acting = format!("agent_id={agent}");
    assert_eq!(
        get(parent, reader, &acting).await.unwrap().status(),
        StatusCode::FORBIDDEN
    );
    let empty = get(parent, reader, "")
        .await
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    assert_eq!(
        empty,
        json!({
            "id":node, "node_key":"nested", "status":"waiting", "output":{"ok":true},
            "body_path":["branch"], "iteration":3, "attempts":[],
            "started_at":"2026-03-10T01:02:03.123000+00:00", "finished_at":null
        })
    );

    let work: Uuid = sqlx::query_scalar("SELECT work_id FROM public.process_runs WHERE id=$1")
        .bind(parent)
        .fetch_one(pool)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO public.process_node_attempts
            (id,node_run_id,number,status,child_run_id,work_id,receipt)
         VALUES (gen_random_uuid(),$1,2,'waiting',$2,NULL,$3),
                (gen_random_uuid(),$1,1,'error',$4,$5,$6)",
    )
    .bind(node)
    .bind(private)
    .bind(json!({
        "call":"example", "arguments":{"secret":true}, "signature":"synthetic",
        "calls":[], "deadline":0, "reply":"synthetic", "rest_effect":{}, "rest_effect_retry_at":0,
        "authorization":{"status":"requested","continuation":"synthetic"}
    }))
    .bind(shared)
    .bind(work)
    .bind(json!({"reply":"visible","authorization":{"continuation":"synthetic"}}))
    .execute(pool)
    .await
    .unwrap();
    let restricted = get(parent, reader, "")
        .await
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    let attempts = &restricted["attempts"];
    assert_eq!(attempts[0]["number"], 1);
    assert_eq!(attempts[0]["child_run_id"], json!(shared));
    assert_eq!(attempts[0]["work_uri"], format!("galaris://work/{work}"));
    assert_eq!(
        attempts[0]["receipt"],
        json!({"reply":"visible","authorization":{}})
    );
    assert_eq!(
        attempts[1]["receipt"],
        json!({"call":"example","authorization":{"status":"requested"}})
    );
    assert!(attempts[1]["child_run_id"].is_null());
    let full = get(parent, owner, &acting)
        .await
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    assert_eq!(full["attempts"][1]["child_run_id"], json!(private));
    sqlx::query("DELETE FROM public.process_node_runs WHERE id=$1")
        .bind(node)
        .execute(pool)
        .await
        .unwrap();
}
