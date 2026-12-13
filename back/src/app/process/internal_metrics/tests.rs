use super::*;

pub(in crate::app::process) async fn verify(
    pool: &sqlx::PgPool,
    client: &reqwest::Client,
    base: &str,
    native: Uuid,
    agent: i32,
    work: Uuid,
    [owner, reader, denied]: [String; 3],
) {
    let run = Uuid::new_v4();
    let child = Uuid::new_v4();
    let node = Uuid::new_v4();
    let attempt = Uuid::new_v4();
    let decision = Uuid::new_v4();
    // Public parent with a private child. Neither has a Rust dispatch marker.
    sqlx::query(
        "WITH config AS (
            INSERT INTO public.share_configs(id,resource_kind,global_access)
            VALUES($1,'process',1) RETURNING id
         ), definition AS (
            INSERT INTO public.process_definitions(agent_id,service_id,engine_process_id,
                label,code,share_id,share_kind)
            SELECT r.launcher_agent_id,d.service_id,$1::uuid::text,'Metrics',$1::uuid::text,config.id,'process'
            FROM public.process_runs r JOIN public.process_definitions d ON d.id=r.process_id
            CROSS JOIN config WHERE r.id=$2 RETURNING id,agent_id
         )
         INSERT INTO public.process_runs(id,process_id,launcher_agent_id,engine_code,
            correlation_id,callback_token,status)
         SELECT $1,id,agent_id,'galaris',$1::uuid::text,'synthetic','success' FROM definition",
    )
    .bind(run).bind(native).execute(pool).await.unwrap();
    let get = |token: &str, query: &str| {
        client
            .get(format!("{base}/internal/runs/{run}/metrics{query}"))
            .bearer_auth(token)
            .send()
    };
    let acting = format!("?agent_id={agent}");
    assert_eq!(
        get(&denied, "").await.unwrap().status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        get(&reader, &acting).await.unwrap().status(),
        StatusCode::FORBIDDEN
    );
    let read = |token: &str, query: &str| {
        let response = get(token, query);
        async move {
            response
                .await
                .unwrap()
                .error_for_status()
                .unwrap()
                .json::<Value>()
                .await
                .unwrap()
        }
    };
    let empty = read(&owner, "").await;
    assert_eq!(empty["direct"]["calls"], 0);
    assert!(empty["direct"]["cost"].is_null());
    assert_eq!(empty["partial"], false);

    sqlx::query(
        "WITH node AS (
            INSERT INTO public.process_node_runs(id,run_id,node_key,occurrence,started_at,finished_at)
            VALUES($1,$2,'sum','one',now()-interval '4 seconds',now()) RETURNING id
         )
         INSERT INTO public.process_node_attempts(id,node_run_id,number,work_id)
         SELECT $3,id,1,$4 FROM node UNION ALL SELECT $5,id,2,NULL::uuid FROM node",
    ).bind(node).bind(run).bind(attempt).bind(work).bind(decision)
        .execute(pool).await.unwrap();
    let missing = read(&owner, "").await;
    assert_eq!(missing["partial"], true);
    assert_eq!(missing["nodes"]["sum"]["calls"], 0);

    sqlx::query(
        "INSERT INTO public.process_runs(id,process_id,launcher_agent_id,engine_code,
            correlation_id,callback_token,status,parent_run_id,caller_node_attempt_id)
         SELECT $1,process_id,launcher_agent_id,'galaris',$1::uuid::text,'synthetic','success',$2,$3
         FROM public.process_runs WHERE id=$4",
    )
    .bind(child)
    .bind(run)
    .bind(attempt)
    .bind(native)
    .execute(pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO public.llm_calls (
            id,process_run_id,work_id,correlation_ref,started_at,created_at,updated_at,status,
            provider_name,effective_model,requested_model,stream,request_messages,
            prompt,system_prompt,response_text,reasoning,tool_calls,usage,
            input_tokens,output_tokens,total_tokens,cache_read_tokens,cache_write_tokens,
            reasoning_tokens,duration,cost,inference_cost,cost_estimated,deleted_at
         )
         SELECT gen_random_uuid(),entry.run,entry.work,entry.correlation,now(),now(),now(),'completed',
                'Synthetic','model','model',false,'[]','private','','','','[]','{}',
                1,2,entry.tokens,0,0,0,1.5,entry.cost,entry.inference,entry.estimated,entry.deleted
         FROM (VALUES
            ($1::uuid,$2::uuid,NULL::text,7,0.25,0.25,false,NULL::timestamptz),
            ($1,NULL,'process-attempt:'||$3::uuid::text,3,0.25,0.25,false,NULL),
            ($4::uuid,NULL,NULL,12,0,0.25,true,now())
         ) entry(run,work,correlation,tokens,cost,inference,estimated,deleted)",
    ).bind(run).bind(work).bind(decision).bind(child).execute(pool).await.unwrap();
    let full = read(&owner, &acting).await;
    assert_eq!(full["partial"], false);
    assert_eq!(full["direct"]["calls"], 2);
    assert_eq!(full["inclusive"]["tokens"], 22);
    assert_eq!(full["inclusive"]["cost"], 0.5);
    assert_eq!(full["inclusive"]["inference_cost"], 0.75);
    assert_eq!(full["inclusive"]["estimated_calls"], 1);
    assert_eq!(full["nodes"]["sum"]["duration_seconds"].as_f64(), Some(4.0));
    assert_eq!(full["nodes"]["sum"]["calls"], 2);
    assert_eq!(full["work_items"][work.to_string()]["tokens"], 7);
    let occurrence = &full["occurrences"][node.to_string()];
    assert_eq!(occurrence["direct"], full["direct"]);
    assert_eq!(occurrence["inclusive"], full["inclusive"]);
    let restricted = read(&reader, "").await;
    assert_eq!(restricted["partial"], true);
    assert_eq!(restricted["inclusive"], full["direct"]);
    assert_eq!(
        restricted["occurrences"][node.to_string()]["inclusive"],
        full["direct"]
    );
    sqlx::query("UPDATE public.share_configs SET global_access=0 WHERE id=$1")
        .bind(run)
        .execute(pool)
        .await
        .unwrap();
    assert_eq!(
        get(&reader, "").await.unwrap().status(),
        StatusCode::FORBIDDEN
    );
}
