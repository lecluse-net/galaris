use super::*;

#[tokio::test]
#[ignore = "requires the synchronized disposable Rust integration database"]
async fn postgres_work_process_activity_complete() -> Result<(), Box<dyn std::error::Error>> {
    let settings = Settings::from_env()?;
    assert_eq!(settings.app_env, "test");
    assert_eq!(settings.database.name, "rust_test");
    let pool = database::pool(&settings.database);
    let mut tx = pool.begin().await?;
    let (claim, lease_token) = seed_work(&mut tx, WorkDriver::Internal).await?;
    let ctx = Context::Work {
        claim: claim.clone(),
        lease_token,
    };
    without_inherited_skills(&mut tx, &ctx, claim.agent_id).await?;
    sqlx::query("INSERT INTO public.services(code,label,description,connection_schema) VALUES('galaris','Galaris','','{}'),('process','Process','','{}') ON CONFLICT(code) DO NOTHING").execute(&mut *tx).await?;
    let account:i32=sqlx::query_scalar("INSERT INTO public.connections(agent_id,service_id,active) SELECT $1,id,true FROM public.services WHERE code='process' RETURNING id").bind(claim.agent_id).fetch_one(&mut *tx).await?;
    let run = Uuid::new_v4();
    let node = Uuid::new_v4();
    let graph = json!({"schema_version":"galaris.bpmn/v2","variables":[{"name":"amount","type":"int","nullable":false}],"nodes":[{"id":"task","kind":"task","config":{"actor":"_launching_agent"},"outputs":["amount"]}]});
    sqlx::query("INSERT INTO public.share_configs(id,resource_kind) VALUES($1,'process')")
        .bind(run)
        .execute(&mut *tx)
        .await?;
    sqlx::query("WITH d AS(INSERT INTO public.process_definitions(agent_id,service_id,engine_process_id,label,share_id,share_kind)
 SELECT $1,id,$3,'Assigned step',$2,'process' FROM public.services WHERE code='galaris' RETURNING id)
 INSERT INTO public.process_runs(id,process_id,launcher_agent_id,engine_code,correlation_id,callback_token,status,launch_snapshot)
 SELECT $2,id,$1,'galaris',$3,'test-only','waiting',$4 FROM d")
 .bind(claim.agent_id).bind(run).bind(run.to_string()).bind(json!({"definition":{"graph":graph}})).execute(&mut *tx).await?;
    sqlx::query(
        "UPDATE public.work SET requester_agent_id=agent_id,data=data||$2::jsonb WHERE id=$1",
    )
    .bind(claim.work_id)
    .bind(json!({"process_run_id":run,"process_node_run_id":node}))
    .execute(&mut *tx)
    .await?;
    assert!(
        !catalogue(&mut tx, &ctx)
            .await?
            .iter()
            .any(|d| d.name == "process_activity_complete")
    );
    sqlx::query("WITH n AS(INSERT INTO public.process_node_runs(id,run_id,node_key,occurrence,status,context) VALUES($2,$1,'task','one','waiting','{}') RETURNING id)
 INSERT INTO public.process_node_attempts(id,node_run_id,number,status,work_id) SELECT gen_random_uuid(),id,1,'accepted',$3 FROM n")
 .bind(run).bind(node).bind(claim.work_id).execute(&mut *tx).await?;
    let defs = catalogue(&mut tx, &ctx).await?;
    let writer = defs
        .iter()
        .find(|d| d.name == "process_activity_complete")
        .expect("assigned activity");
    let action = |amount: Value| EffectCall {
        turn_id: Uuid::new_v4(),
        operation_id: Uuid::new_v4(),
        tool_call_id: Uuid::new_v4().to_string(),
        tool_name: writer.name.clone(),
        policy: writer.policy,
        arguments: serde_json::from_value(json!({"output":{"amount":amount},"message":"Done"}))
            .unwrap(),
    };
    let accepted = action(json!(27));
    let binding = &writer.binding;
    assert!(matches!(
        invoke(&mut tx, &ctx, binding, &action(json!("27"))).await?,
        Outcome::Rejected(_)
    ));
    let Outcome::Completed(value) = invoke(&mut tx, &ctx, binding, &accepted).await? else {
        panic!()
    };
    assert_eq!(value, json!({"accepted":true}));
    verify_receipt(&mut tx, &ctx, binding, &accepted, &value).await?;
    assert!(matches!(
        invoke(&mut tx, &ctx, binding, &action(json!(28))).await?,
        Outcome::Rejected(_)
    ));
    let stored: Value = sqlx::query_scalar(
        "SELECT context->'activity_result' FROM public.process_node_runs WHERE id=$1",
    )
    .bind(node)
    .fetch_one(&mut *tx)
    .await?;
    assert_eq!(
        stored,
        json!({"output":{"amount":{"type":"int","value":27}},"message":"Done"})
    );
    sqlx::query("UPDATE public.connections SET active=false WHERE id=$1")
        .bind(account)
        .execute(&mut *tx)
        .await?;
    assert!(
        verify_receipt(&mut tx, &ctx, binding, &accepted, &value)
            .await
            .is_err()
    );
    tx.rollback().await?;
    Ok(())
}
