use super::*;

pub(in crate::app::process) async fn verify(
    pool: &sqlx::PgPool,
    client: &reqwest::Client,
    base: &str,
    parent: Uuid,
    agent: i32,
    [owner, reader, denied]: [String; 3],
) {
    // A pre-cutover run has neither a Rust dispatch marker nor a profile.
    let run = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO public.process_runs(
            id,process_id,parent_run_id,launcher_agent_id,engine_code,correlation_id,
            callback_token,status,launch_snapshot,finished_at)
         SELECT $2,process_id,id,launcher_agent_id,'galaris',$2::uuid::text,
            'synthetic-private','error',$3,now()
         FROM public.process_runs WHERE id=$1",
    )
    .bind(parent)
    .bind(run)
    .bind(json!({
        "process_label":"Review run",
        "private":"synthetic-private",
        "definition":{"revision":17,"graph":{
            "actors":[{"id":"_launching_agent"},{"id":"reviewer"},{"id":"_agent_manager"},
                {"id":"_conversation_participant"}],
            "nodes":[{"id":"review","title":"Review","kind":"task"}]
        }}
    }))
    .execute(pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO public.process_node_runs
           (id,run_id,node_key,occurrence,admission_order,status,context,output)
         SELECT gen_random_uuid(),$1,'review',i::text,i,
           CASE WHEN i=130 THEN 'error' ELSE 'success' END,
           jsonb_build_object('loop',jsonb_build_object('index',i),'private','synthetic-private')
              || CASE WHEN i=131 THEN '{\"multi_instance_child\":true}'::jsonb ELSE '{}'::jsonb END,
           jsonb_build_object('result',i)
         FROM generate_series(1,131) AS i",
    )
    .bind(run)
    .execute(pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO public.process_run_events(run_id,source,event_type,payload)
         VALUES ($1,'fixture','first','{}'),
                ($1,'fixture','run.inputs.provenance','{\"hidden\":\"synthetic-private\"}'),
                ($1,'fixture','second','{}')",
    )
    .bind(run)
    .execute(pool)
    .await
    .unwrap();

    let get = |token: &str, query: &str| {
        client
            .get(format!("{base}/internal/runs/{run}?{query}"))
            .bearer_auth(token)
            .send()
    };
    assert_eq!(
        get(&denied, "").await.unwrap().status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        get(&reader, &format!("agent_id={agent}"))
            .await
            .unwrap()
            .status(),
        StatusCode::FORBIDDEN
    );
    for invalid in ["agent_id=0", "after_event=-1", "page_size=501", "page=bad"] {
        assert_eq!(
            get(&owner, invalid).await.unwrap().status(),
            StatusCode::UNPROCESSABLE_ENTITY
        );
    }
    let first = get(&reader, "page_size=1")
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    assert_eq!(first["parent_run_id"], json!(parent));
    assert_eq!(first["graph"]["actors"], json!([{"id":"reviewer"}]));
    assert_eq!(first["can_control"], false);
    assert!(first["retry_options"].is_null());
    assert_eq!(first["total"], 131);
    assert_eq!(first["node_statuses"], json!({"review":"error"}));
    assert_eq!(first["nodes"][0]["iteration"], 1);
    assert_eq!(first["events"][0]["type"], "first");
    assert_eq!(first["event_cursor"], first["events"][0]["id"]);
    assert!(!first.to_string().contains("synthetic-private"));

    let next = format!("page=2&page_size=129&after_event={}", first["event_cursor"]);
    let last = get(&owner, &next)
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    assert_eq!(last["can_control"], true);
    assert_eq!(
        last["retry_options"],
        json!({"repeated":["Review"],"checkpoint":null})
    );
    assert_eq!(last["nodes"].as_array().unwrap().len(), 2);
    assert_eq!(last["nodes"][0]["iteration"], 130);
    assert_eq!(last["events"].as_array().unwrap().len(), 1);
    assert_eq!(last["events"][0]["type"], "second");
    let end = format!(
        "page=3&page_size=500&agent_id={agent}&after_event={}",
        last["event_cursor"]
    );
    let empty = get(&owner, &end)
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    assert_eq!(empty["total"], 131);
    assert_eq!(empty["nodes"], json!([]));
    assert_eq!(empty["events"], json!([]));
    assert_eq!(empty["event_cursor"], last["event_cursor"]);

    files::verify(pool, client, base, run, &owner, &reader).await;
    sqlx::query("DELETE FROM public.process_node_runs WHERE run_id=$1")
        .bind(run)
        .execute(pool)
        .await
        .unwrap();
    sqlx::query("DELETE FROM public.process_run_events WHERE run_id=$1")
        .bind(run)
        .execute(pool)
        .await
        .unwrap();
    operational::verify(pool, client, base, run, &owner, &reader).await;
    sqlx::query("DELETE FROM public.process_runs WHERE id=$1")
        .bind(run)
        .execute(pool)
        .await
        .unwrap();
}
