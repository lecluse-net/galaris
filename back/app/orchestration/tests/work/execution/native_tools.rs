//! Work admission through the real MCP and Services permits, without an
//! external provider. Savepoints simulate complete and interrupted dispatches.
use super::*;
use crate::app::mcp::native::{Context, Outcome, catalogue, invoke, verify_receipt};
use sqlx::Acquire;
#[path = "native_tools/activity.rs"]
mod activity;
#[path = "native_tools/control.rs"]
mod control;
#[cfg(target_os = "linux")]
#[path = "native_tools/image_approval.rs"]
mod image_approval;
#[path = "native_tools/memory.rs"]
mod memory;
#[path = "native_tools/memory_search.rs"]
mod memory_search;
#[path = "native_tools/messenger.rs"]
mod messenger;
#[path = "native_tools/portraits.rs"]
mod portraits;
#[cfg(target_os = "linux")]
#[path = "native_tools/private_files.rs"]
mod private_files;
#[path = "native_tools/search_approval.rs"]
mod search_approval;
#[path = "native_tools/search.rs"]
mod search;
#[path = "native_tools/review.rs"]
mod review;
#[path = "native_tools/external_mcp.rs"]
mod external_mcp;

#[tokio::test]
#[ignore = "requires the synchronized disposable Rust integration database"]
async fn postgres_work_calendar_reads() -> Result<(), Box<dyn std::error::Error>> {
    let settings = Settings::from_env()?;
    assert_eq!(settings.app_env, "test");
    assert_eq!(settings.database.name, "rust_test");
    let pool = database::pool(&settings.database);
    let mut tx = pool.begin().await?;
    let (claim, lease_token) = seed_work(&mut tx, WorkDriver::Internal).await?;
    let agent = claim.agent_id;
    let ctx = Context::Work { claim, lease_token };
    without_inherited_skills(&mut tx, &ctx, agent).await?;
    sqlx::query("INSERT INTO public.services(code,label,description,connection_schema)
        VALUES('service','Services','','{}') ON CONFLICT(code) DO NOTHING")
        .execute(&mut *tx).await?;
    sqlx::query("INSERT INTO public.connections(agent_id,service_id,active)
        SELECT $1,id,true FROM public.services WHERE code='service'")
        .bind(agent).execute(&mut *tx).await?;
    let key = Encryption::from_master_key(Some("synthetic services work key for testing"), false)?;
    Box::pin(crate::app::calendar::mcp::tests::check(&mut tx, &ctx, agent, &key)).await?;
    tx.rollback().await?;
    Ok(())
}

#[tokio::test]
#[ignore = "requires the synchronized disposable Rust integration database"]
async fn postgres_work_tools_fence_mutations_across_attempts()
-> Result<(), Box<dyn std::error::Error>> {
    crate::subscribe_agent_events();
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
    assert!(catalogue(&mut tx, &ctx).await?.is_empty());
    let mut connections = Vec::<i32>::new();
    for code in ["agent", "contact", "work", "service"] {
        sqlx::query(
            "INSERT INTO public.services (code,label,description,connection_schema)
             VALUES ($1,$1,'','{}') ON CONFLICT(code) DO NOTHING",
        )
        .bind(code)
        .execute(&mut *tx)
        .await?;
        connections.push(
            sqlx::query_scalar(
                "INSERT INTO public.connections (service_id,agent_id,active)
             SELECT id,$1,true FROM public.services WHERE code=$2 RETURNING id",
            )
            .bind(claim.agent_id)
            .bind(code)
            .fetch_one(&mut *tx)
            .await?,
        );
    }
    use crate::app::mcp::native::{
        catalogue_with_approval, invoke_with_approval, verify_receipt_with_key,
    };
    let encryption =
        Encryption::from_master_key(Some("synthetic services work key for testing"), false)?;
    assert!(
        !catalogue_with_approval(&mut tx, &ctx)
            .await?
            .iter()
            .any(|d| d.name.starts_with("service_"))
    );
    sqlx::query(
        "INSERT INTO public.connection_params (connection_id,param_name,param_value)
           VALUES ($1,'services.management_scope','personal')",
    )
    .bind(connections[3])
    .execute(&mut *tx)
    .await?;
    let definitions = catalogue_with_approval(&mut tx, &ctx).await?;
    for definition in &definitions {
        crate::app::mcp::arguments::assert_contract(&definition.name, &definition.schema);
    }
    let tool = |name: &str| definitions.iter().find(|def| def.name == name).unwrap();
    let proposal = |name: &str, args: Value| EffectCall {
        operation_id: Uuid::new_v4(),
        turn_id: Uuid::new_v4(),
        tool_call_id: "synthetic-call".into(),
        tool_name: name.into(),
        arguments: args.as_object().unwrap().clone(),
        policy: tool(name).policy,
    };
    assert!(!definitions.iter().any(|def| def.name == "contact_update"));
    for (name, args) in [
        ("services_list", json!({})),
        ("service_list", json!({"search":"work"})),
        ("service_get", json!({"service_code":"work"})),
        (
            "service_connection_get",
            json!({"service_code":"work","agent_id":claim.agent_id}),
        ),
        (
            "service_connection_function_list",
            json!({"service_code":"work","agent_id":claim.agent_id}),
        ),
        (
            "service_function_list",
            json!({"service_code":"work","agent_id":claim.agent_id}),
        ),
        (
            "service_function_get",
            json!({"service_code":"work","agent_id":claim.agent_id,"function_name":"work_get"}),
        ),
        (
            "service_connection_list",
            json!({"agent_id":claim.agent_id}),
        ),
    ] {
        let target = &tool(name).binding;
        let call = proposal(name, args);
        let Outcome::Completed(value) =
            invoke_with_approval(&mut tx, &ctx, target, &call, &encryption).await?
        else {
            panic!()
        };
        assert!(value.as_str().unwrap().contains("work"));
        verify_receipt_with_key(&mut tx, &ctx, target, &call, &value, Some(&encryption)).await?;
    }
    assert!(!definitions.iter().any(|d| d.name == "service_impact"));
    let global = proposal("service_function_list", json!({"service_code":"work"}));
    assert!(matches!(
        invoke_with_approval(
            &mut tx,
            &ctx,
            &tool("service_function_list").binding,
            &global,
            &encryption
        )
        .await?,
        Outcome::Rejected(_)
    ));
    let foreign = proposal("service_connection_list", json!({"agent_id":i32::MAX}));
    let account = &tool("service_connection_list").binding;
    assert!(matches!(
        invoke(&mut tx, &ctx, account, &foreign).await?,
        Outcome::Rejected(_)
    ));
    sqlx::query("UPDATE public.connection_params SET param_value='all' WHERE connection_id=$1 AND param_name='services.management_scope'")
        .bind(connections[3]).execute(&mut *tx).await?;
    assert!(invoke(&mut tx, &ctx, account, &foreign).await.is_err());
    let impact = catalogue_with_approval(&mut tx, &ctx)
        .await?
        .into_iter()
        .find(|d| d.name == "service_impact")
        .unwrap();
    let mut call = proposal("service_list", json!({"service_code":"work"}));
    call.tool_name = impact.name.clone();
    call.policy = impact.policy;
    let Outcome::Completed(value) =
        invoke_with_approval(&mut tx, &ctx, &impact.binding, &call, &encryption).await?
    else {
        panic!("impact")
    };
    let page: Value = serde_json::from_str(value.as_str().unwrap())?;
    assert_eq!(page["deletion_blocked"], true);
    verify_receipt_with_key(
        &mut tx,
        &ctx,
        &impact.binding,
        &call,
        &value,
        Some(&encryption),
    )
    .await?;
    let progress = &tool("work_update").binding;
    let update = proposal(
        "work_update",
        json!({"plan":{"key":"research","label":"Synthetic","state":"doing"},"merge":false}),
    );
    assert_eq!(update.policy, EffectPolicy::Idempotent);
    let Outcome::Completed(receipt) = invoke(&mut tx, &ctx, progress, &update).await? else {
        panic!()
    };
    assert_eq!(receipt["status"], "recorded");
    assert_eq!(receipt["work_plan_revision"], 1);
    verify_receipt(&mut tx, &ctx, progress, &update, &receipt).await?;
    let reader = &tool("work_get").binding;
    let query = proposal(
        "work_get",
        json!({"work_id":format!("galaris://work/{}",claim.work_id)}),
    );
    let Outcome::Completed(snapshot) = invoke(&mut tx, &ctx, reader, &query).await? else {
        panic!()
    };
    let view: Value = serde_json::from_str(snapshot.as_str().unwrap())?;
    assert_eq!(view["agent"]["id"], claim.agent_id);
    assert_eq!(view["execution_context"]["effort"], "standard");
    assert!(view["failure_source"].is_null());
    assert_eq!(view["work_plan_revision"], 1);
    assert_eq!(view["progress"]["current"], "Synthetic");
    assert_eq!(view["progress"]["done"], 0);
    verify_receipt(&mut tx, &ctx, reader, &query, &snapshot).await?;
    for args in [json!({}), json!({"work_id":null}), json!({"work_id":"wrong"}), json!({"id":"wrong"})] {
        assert!(matches!(invoke(&mut tx, &ctx, reader, &proposal("work_get", args)).await?,
            Outcome::Rejected(_)));
    }
    {
        let mut tree = tx.begin().await?;
        let [root, group, done, current, other] = [(); 5].map(|_| Uuid::new_v4());
        let plan = json!({"steps":[{"steps":[{"label":"Extract"},{"label":"Check"}]},
            {"label":"Publish"}],"cursor":0,"brief":{"objective":" Verify inputs "}});
        sqlx::query(r#"INSERT INTO public.work(id,agent_id,label,status,ai,cost,parent_id,data,plan) VALUES
            ($1,$6,'Root','PLAN',true,0,NULL,'{"language":"fr"}',$7),
            ($2,$6,'Group','PLAN',true,0,$1,'{"plan_step":0}',$8),
            ($3,$6,'Extract','SUCCESS',true,0,$2,'{"plan_step":0}','null'),
            ($4,$6,'Check','EXEC',true,0,$2,'{"plan_step":1}',NULL),
            ($5,$6,'Separate request','SUCCESS',true,0,$1,'{"plan_step":1,"delegated":true}',NULL)"#)
            .bind(root).bind(group).bind(done).bind(current).bind(other).bind(claim.agent_id)
            .bind(&plan).bind(json!({"steps":plan["steps"][0]["steps"],"cursor":1}))
            .execute(&mut *tree).await?;
        let inspect = |id: Uuid| proposal("work_get", json!({"work_id":format!("galaris://work/{id}")}));
        for id in [root, current] {
            let Outcome::Completed(value) = invoke(&mut tree, &ctx, reader, &inspect(id)).await? else { panic!() };
            let result: Value = serde_json::from_str(value.as_str().unwrap())?;
            assert_eq!(result["progress"], json!({"root_id":root,"status":"PLAN","objective":"Verify inputs",
                "done":1,"total":3,"percent":33,"current":"Check"}));
        }
        sqlx::query("UPDATE public.work SET status='ERROR' WHERE id IN ($1,$2)")
            .bind(root).bind(current).execute(&mut *tree).await?;
        sqlx::query("UPDATE public.work SET plan=plan||$2 WHERE id=$1")
            .bind(group).bind(json!({"collection":{"key":"sample"},"inventory":{"item_count":1}}))
            .execute(&mut *tree).await?;
        let Outcome::Completed(value) = invoke(&mut tree, &ctx, reader, &inspect(group)).await? else { panic!() };
        let result: Value = serde_json::from_str(value.as_str().unwrap())?;
        assert_eq!(result["progress"]["current"], "Échec : Check");
        assert_eq!(result["progress"]["total"], 4);
        assert_eq!(result["progress"]["percent"], 25);
        let objective = "é".repeat(4_001);
        sqlx::query("UPDATE public.work SET plan=jsonb_set(plan,'{brief,objective}',to_jsonb($2::text)) WHERE id=$1")
            .bind(root).bind(format!("{objective} Bearer never-return-this")).execute(&mut *tree).await?;
        sqlx::query("UPDATE public.work SET plan=jsonb_set(plan,'{inventory,item_count}','1000000000') WHERE id=$1")
            .bind(group).execute(&mut *tree).await?;
        let Outcome::Completed(value) = invoke(&mut tree, &ctx, reader, &inspect(current)).await? else { panic!() };
        let result: Value = serde_json::from_str(value.as_str().unwrap())?;
        assert_eq!(result["progress"]["objective"], format!("{objective} Bearer [redacted]"));
        assert_eq!(result["progress"]["total"], 1_000_000_003_u64);
        tree.rollback().await?;
    }
    assert!(invoke(&mut tx, &ctx, progress, &update).await.is_err());
    let mut other = update.clone();
    other
        .arguments
        .insert("work_id".into(), json!(Uuid::new_v4()));
    other.operation_id = Uuid::new_v4();
    other.turn_id = Uuid::new_v4();
    assert!(matches!(
        invoke(&mut tx, &ctx, progress, &other).await?,
        Outcome::Rejected(_)
    ));
    let revision: i64 = sqlx::query_scalar(
        "SELECT (data->>'work_plan_revision')::bigint FROM public.work WHERE id=$1",
    )
    .bind(claim.work_id)
    .fetch_one(&mut *tx)
    .await?;
    assert_eq!(revision, 1);
    let mut foreign = tx.begin().await?;
    let (stranger, _) = seed_work(&mut foreign, WorkDriver::Internal).await?;
    let hidden = proposal(
        "work_get",
        json!({"work_id":format!("galaris://work/{}",stranger.work_id)}),
    );
    assert!(matches!(
        invoke(&mut foreign, &ctx, reader, &hidden).await?,
        Outcome::Rejected(_)
    ));
    sqlx::query("UPDATE public.work SET requester_agent_id=$2,status='ERROR',lease_token=NULL,
        lease_expires_at=NULL,execution_result=$3 WHERE id=$1")
        .bind(stranger.work_id).bind(claim.agent_id).bind(json!({
            "success":false,"tools_used":["file_read","file_read"],"metadata":{"driver_code":"internal","prompt":"never-return-this"},
            "messages":[{"success":false,"type":"tool","tool_name":"file_read","content":"Missing file"},
                        {"success":true,"content":"never-return-this"}]
        })).execute(&mut *foreign).await?;
    sqlx::query("UPDATE public.work_attempts SET status='ERROR',finished_at=now(),
        error='The action returned a failed result.' WHERE id=$1")
        .bind(stranger.attempt_id).execute(&mut *foreign).await?;
    sqlx::query("INSERT INTO public.llm_calls(id,work_id,purpose,provider_name,requested_model,effective_model,status,
        stream,request_messages,prompt,system_prompt,response_text,reasoning,tool_calls,usage,input_tokens,output_tokens,
        total_tokens,cache_read_tokens,cache_write_tokens,reasoning_tokens,duration,started_at,completed_at,created_at,updated_at,cost,error,correlation_ref)
        SELECT gen_random_uuid(),$1,'agent.exec','synthetic','test','test','failed',false,'[]','never-return-this','','','','[]','{}',
            1,1,2,0,0,0,1,now()-age,now(),now(),now(),0.01,message,reference
        FROM (VALUES (interval '2 seconds','Model stopped',NULL),(interval '1 second','never-return-this','other')) AS calls(age,message,reference)")
        .bind(stranger.work_id).execute(&mut *foreign).await?;
    let Outcome::Completed(failed) = invoke(&mut foreign, &ctx, reader, &hidden).await? else {panic!()};
    assert!(!failed.to_string().contains("never-return-this"));
    let failure: Value = serde_json::from_str(failed.as_str().unwrap())?;
    assert_eq!(failure["failure_reason"], "Missing file");
    assert_eq!(failure["failure_source"], "execution_tool:file_read");
    assert_eq!(failure["latest_llm_call"]["error"], "Model stopped");
    assert_eq!(failure["execution_context"]["tools_used"], json!(["file_read"]));
    assert_eq!(failure["sender_agent"]["id"],claim.agent_id);
    verify_receipt(&mut foreign,&ctx,reader,&hidden,&failed).await?;
    sqlx::query("UPDATE public.work_attempts SET error='Deadline exceeded' WHERE id=$1")
        .bind(stranger.attempt_id).execute(&mut *foreign).await?;
    let Outcome::Completed(updated) = invoke(&mut foreign,&ctx,reader,&hidden).await? else {panic!()};
    let updated: Value = serde_json::from_str(updated.as_str().unwrap())?;
    assert_eq!(updated["failure_source"],"attempt");
    assert_eq!(updated["failure_reason"],"Deadline exceeded");
    // Preserve first-use order beyond 128 distinct tools. Redact even when
    // the credential appears after a long, otherwise legitimate diagnostic.
    let mut names: Vec<_> = (0..129).map(|i| format!("tool_{i}")).collect();
    names.push("long_tool_".repeat(30));
    let mut recorded = names.clone();
    recorded.push(names[0].clone());
    let detail = "é".repeat(1_001);
    sqlx::query("UPDATE public.work SET execution_result=$2 WHERE id=$1")
        .bind(stranger.work_id)
        .bind(json!({"success":false,"tools_used":recorded,"metadata":{
            "model_name":detail,"failure_reason":format!("{detail} Bearer never-return-this"),
            "prompt":"never-return-this"}}))
        .execute(&mut *foreign).await?;
    let Outcome::Completed(full) = invoke(&mut foreign, &ctx, reader, &hidden).await? else { panic!() };
    assert!(!full.as_str().unwrap().contains("never-return-this"));
    let full: Value = serde_json::from_str(full.as_str().unwrap())?;
    assert_eq!(full["execution_context"]["tools_used"], json!(names));
    assert_eq!(full["execution_context"]["model_name"], detail);
    assert_eq!(full["failure_source"], "execution_metadata");
    assert_eq!(full["failure_reason"], format!("{detail} Bearer [redacted]"));
    let reason = format!("{} missing final input", "é".repeat(3800));
    sqlx::query("UPDATE public.work SET status='SUCCESS',data=data || $2 WHERE id=$1")
        .bind(stranger.work_id).bind(json!({"objective_blocker":format!("  {reason}  ")}))
        .execute(&mut *foreign).await?;
    let Outcome::Completed(blocked) = invoke(&mut foreign,&ctx,reader,&hidden).await? else {panic!()};
    let blocked: Value = serde_json::from_str(blocked.as_str().unwrap())?;
    assert_eq!(blocked["outcome"], "BLOCKED");
    assert_eq!(blocked["objective_blocker"], reason);
    foreign.rollback().await?;
    sqlx::query("UPDATE public.connections SET active=false WHERE id=$1")
        .bind(connections[2])
        .execute(&mut *tx)
        .await?;
    assert!(
        verify_receipt(&mut tx, &ctx, progress, &update, &receipt)
            .await
            .is_err()
    );
    assert!(
        verify_receipt(&mut tx, &ctx, reader, &query, &snapshot)
            .await
            .is_err()
    );
    // The target may be a colleague, but only professional fields are visible.
    let mut probe = tx.begin().await?;
    let (other, _) = seed_work(&mut probe, WorkDriver::Internal).await?;
    Box::pin(delegated_directory(
        &mut probe,
        &ctx,
        claim.agent_id,
        other.agent_id,
        connections[0],
    ))
    .await?;
    let long = "é".repeat(4200);
    sqlx::query(
        "UPDATE public.agents SET job_description=$2, personality=$3, avatar=$4 WHERE id=$1",
    )
    .bind(other.agent_id)
    .bind(&long)
    .bind("ligne 1\nligne 2")
    .bind(b"private-avatar".as_slice())
    .execute(&mut *probe)
    .await?;
    sqlx::query("UPDATE public.work SET data=data || '{\"language\":\"fr\"}'::jsonb WHERE id=$1")
        .bind(claim.work_id)
        .execute(&mut *probe)
        .await?;
    let profile = &tool("agent_get").binding;
    let read = proposal("agent_get", json!({"agent_id":other.agent_id}));
    let Outcome::Completed(value) = invoke(&mut probe, &ctx, profile, &read).await? else {
        panic!()
    };
    let object: Value = serde_json::from_str(value.as_str().unwrap())?;
    assert_eq!(object["agent_id"], other.agent_id);
    assert_eq!(object.as_object().unwrap().len(), 2);
    let text = object["profile"].as_str().unwrap();
    assert!(text.contains(&long));
    assert!(text.contains("Personnalité : ligne 1 ligne 2"));
    assert!(text.contains("Fonction : Synthetic (Femme)"));
    assert!(text.contains(&format!("galaris://agent/{}/avatar", other.agent_id)));
    assert!(!text.contains("@example.invalid") && !text.contains("private-avatar"));
    verify_receipt(&mut probe, &ctx, profile, &read, &value).await?;
    for args in [
        json!({"agent_id":true}),
        json!({"agent_id":other.agent_id,"admin":true}),
    ] {
        assert!(matches!(
            invoke(&mut probe, &ctx, profile, &proposal("agent_get", args)).await?,
            Outcome::Rejected(_)
        ));
    }
    let mut revoked = probe.begin().await?;
    sqlx::query(
        "INSERT INTO public.connection_function_state(connection_id,function_name,enabled,state)
        VALUES($1,'agent_get',true,'ask')",
    )
    .bind(connections[0])
    .execute(&mut *revoked)
    .await?;
    assert!(
        verify_receipt(&mut revoked, &ctx, profile, &read, &value)
            .await
            .is_err()
    );
    assert!(invoke(&mut revoked, &ctx, profile, &read).await.is_err());
    revoked.rollback().await?;
    sqlx::query("UPDATE public.agents SET personality=NULL WHERE id=$1")
        .bind(other.agent_id)
        .execute(&mut *probe)
        .await?;
    // The stored profile describes what was read. A later edit is allowed
    // while the same agent is visible under the same grant.
    verify_receipt(&mut probe, &ctx, profile, &read, &value).await?;
    assert!(text.contains("Personnalité : ligne 1 ligne 2"));
    sqlx::query("UPDATE public.agents SET deleted_at=now() WHERE id=$1")
        .bind(other.agent_id)
        .execute(&mut *probe)
        .await?;
    assert!(
        verify_receipt(&mut probe, &ctx, profile, &read, &value)
            .await
            .is_err()
    );
    assert!(matches!(
        invoke(&mut probe, &ctx, profile, &read).await?,
        Outcome::Rejected(_)
    ));
    probe.rollback().await?;
    let directory = &tool("team_list").binding;
    let read = proposal("team_list", json!({}));
    let Outcome::Completed(page) = invoke(&mut tx, &ctx, directory, &read).await? else {
        panic!()
    };
    verify_receipt(&mut tx, &ctx, directory, &read, &page).await?;
    assert!(
        verify_receipt(&mut tx, &ctx, directory, &read, &Value::Null)
            .await
            .is_err()
    );
    let invalid = proposal("team_list", json!({"limit":0}));
    assert!(matches!(
        invoke(&mut tx, &ctx, directory, &invalid).await?,
        Outcome::Rejected(_)
    ));
    sqlx::query(
        "INSERT INTO public.connection_function_state (connection_id,function_name,enabled,state)
          VALUES ($1,'team_list',true,'ask')",
    )
    .bind(connections[0])
    .execute(&mut *tx)
    .await?;
    assert!(
        verify_receipt(&mut tx, &ctx, directory, &read, &page)
            .await
            .is_err()
    );
    assert!(invoke(&mut tx, &ctx, directory, &read).await.is_err());

    let create = &tool("contact_create").binding;
    let call = proposal(
        "contact_create",
        json!({"display_name":"Synthetic Person","email":"fresh@example.org"}),
    );
    assert_eq!(call.policy, EffectPolicy::NonIdempotent);
    let stale = Context::Work {
        claim: claim.clone(),
        lease_token: Uuid::new_v4(),
    };
    assert!(invoke(&mut tx, &stale, create, &call).await.is_err());
    let mut forged = call.clone();
    forged.policy = EffectPolicy::Read;
    assert!(invoke(&mut tx, &ctx, create, &forged).await.is_err());
    let mut interrupted = tx.begin().await?;
    assert!(matches!(
        invoke(&mut interrupted, &ctx, create, &call).await?,
        Outcome::Completed(_)
    ));
    interrupted.rollback().await?;
    let Outcome::Completed(result) = invoke(&mut tx, &ctx, create, &call).await? else {
        panic!()
    };
    verify_receipt(&mut tx, &ctx, create, &call, &result).await?;
    assert!(invoke(&mut tx, &ctx, create, &call).await.is_err());

    let successor = WorkClaim {
        attempt_id: Uuid::new_v4(),
        ..claim.clone()
    };
    let lease = Uuid::new_v4();
    sqlx::query(
        "UPDATE public.work_attempts SET status='RETRY', finished_at=clock_timestamp() WHERE id=$1",
    )
    .bind(claim.attempt_id)
    .execute(&mut *tx)
    .await?;
    sqlx::query(
        "INSERT INTO public.work_attempts (id,work_id,attempt_number,phase,status,worker_id,lease_token,data)
         SELECT $2,work_id,2,'EXEC','CLAIMED','synthetic-successor',$3,jsonb_build_object('agent_run',data->'agent_run')
         FROM public.work_attempts WHERE id=$1",
    ).bind(claim.attempt_id).bind(successor.attempt_id).bind(lease).execute(&mut *tx).await?;
    sqlx::query("UPDATE public.work SET lease_token=$2 WHERE id=$1")
        .bind(claim.work_id)
        .bind(lease)
        .execute(&mut *tx)
        .await?;
    let resumed = Context::Work {
        claim: successor,
        lease_token: lease,
    };
    verify_receipt(&mut tx, &resumed, create, &call, &result).await?;
    let mut altered = call.clone();
    altered
        .arguments
        .insert("email".into(), json!("different@example.org"));
    assert!(
        verify_receipt(&mut tx, &resumed, create, &altered, &result)
            .await
            .is_err()
    );
    assert!(
        verify_receipt(&mut tx, &resumed, create, &call, &json!("forged"))
            .await
            .is_err()
    );
    altered.operation_id = Uuid::new_v4();
    assert!(invoke(&mut tx, &resumed, create, &altered).await.is_err());
    altered.operation_id = call.operation_id;
    altered.turn_id = Uuid::new_v4();
    assert!(invoke(&mut tx, &resumed, create, &altered).await.is_err());
    let total: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM public.memory_items WHERE owner_agent_id=$1
            AND managed_source_kind='messenger_contact'",
    )
    .bind(claim.agent_id)
    .fetch_one(&mut *tx)
    .await?;
    assert_eq!(total, 1);
    sqlx::query("UPDATE public.connections SET active=false WHERE id=$1")
        .bind(connections[1])
        .execute(&mut *tx)
        .await?;
    assert!(
        verify_receipt(&mut tx, &resumed, create, &call, &result)
            .await
            .is_err()
    );
    tx.rollback().await?;
    Ok(())
}

#[tokio::test]
#[ignore = "requires the synchronized disposable Rust integration database"]
async fn postgres_work_approval_binds_parked_operation_and_current_permissions()
-> Result<(), Box<dyn std::error::Error>> {
    for (name, filter) in [("team_list", "search"), ("agent_list", "team_name")] {
        approval_journey(name, filter).await?;
    }
    Ok(())
}

async fn approval_journey(name: &str, filter: &str) -> Result<(), Box<dyn std::error::Error>> {
    use crate::{
        app::{
            mcp::native,
            services::authorization_read::{self, Scope},
            orchestration::work::execution::WaitingTool,
        },
        core::user::{Actor, Profile},
    };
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
    let owner = authorize_work(&mut tx, &claim)
        .await?
        .requester_user_id
        .unwrap();
    let encryption =
        Encryption::from_master_key(Some("synthetic work approval key for testing"), false)?;
    let role: i32 = sqlx::query_scalar("INSERT INTO public.roles(code) VALUES ($1) RETURNING id")
        .bind(format!("approval-{}", Uuid::new_v4()))
        .fetch_one(&mut *tx)
        .await?;
    sqlx::query("INSERT INTO public.assignments (user_id,role_id,is_default) VALUES ($1,$2,true)")
        .bind(owner)
        .bind(role)
        .execute(&mut *tx)
        .await?;
    sqlx::query(
        "INSERT INTO public.services (code,label,description,connection_schema)
             VALUES ('agent','Agent','','{}') ON CONFLICT(code) DO NOTHING",
    )
    .execute(&mut *tx)
    .await?;
    let connection: i32 = sqlx::query_scalar(
        "INSERT INTO public.connections(service_id,agent_id,active)
        SELECT id,$1,true FROM public.services WHERE code='agent' RETURNING id",
    )
    .bind(claim.agent_id)
    .fetch_one(&mut *tx)
    .await?;
    sqlx::query(
        "INSERT INTO public.connection_function_state (connection_id,function_name,enabled,state)
          VALUES ($1,$2,true,'ask')",
    )
    .bind(connection)
    .bind(name)
    .execute(&mut *tx)
    .await?;
    sqlx::query("UPDATE public.work SET attempt_count=1 WHERE id=$1")
        .bind(claim.work_id)
        .execute(&mut *tx)
        .await?;
    let actor = Actor {
        user: Profile {
            id: owner,
            email: "work-approval@example.invalid".into(),
            display_name: None,
            language: None,
            document_open_mode: "default".into(),
            document_library_mode: "default".into(),
            is_active: true,
            invitation_pending: false,
            avatar_url: None,
            created_at: chrono::Utc::now(),
        },
        role_id: Some(role),
        web_session: true,
        session_family: None,
        auth_version: 0,
        api_token_label: None,
        api_token_hash: None,
    };
    let scope = || Scope {
        viewer: owner,
        manage_all: false,
    };
    let binding = native::catalogue_with_approval(&mut tx, &ctx)
        .await?
        .into_iter()
        .find(|d| d.name == name)
        .unwrap()
        .binding;
    for choice in ["approve", "cancel", "expire", "deny"] {
        let call = EffectCall {
            operation_id: Uuid::new_v4(),
            turn_id: Uuid::new_v4(),
            tool_call_id: choice.into(),
            tool_name: name.into(),
            arguments: [(filter.into(), json!(choice))].into_iter().collect(),
            policy: EffectPolicy::Read,
        };
        let Outcome::ApprovalRequired(id) =
            native::invoke_with_approval(&mut tx, &ctx, &binding, &call, &encryption).await?
        else {
            panic!()
        };
        assert!(native::pending(&mut tx, id).await?);
        if choice == "approve" {
            let mut probe = tx.begin().await?;
            let other: Uuid = sqlx::query_scalar(
                "INSERT INTO public.work(id,label,ai,cost,agent_id,requester_user_id,status)
                VALUES(gen_random_uuid(),'Independent',true,0,$1,$2,'EXEC') RETURNING id",
            )
            .bind(claim.agent_id)
            .bind(owner)
            .fetch_one(&mut *probe)
            .await?;
            native::invalidate_work(&mut probe, other).await?;
            assert!(native::pending(&mut probe, id).await?);
            native::invalidate_work(&mut probe, claim.work_id).await?;
            assert!(!native::pending(&mut probe, id).await?);
            probe.rollback().await?;
        }
        assert!(
            matches!(native::resume(&mut tx,&ctx,&binding,&call,id,&encryption).await?,Outcome::ApprovalRequired(ticket) if ticket==id)
        );
        assert_eq!(
            authorization_read::answer(
                &mut tx,
                Some(&encryption),
                scope(),
                &actor,
                id,
                true,
                false
            )
            .await?,
            None
        );
        let parked = WaitingTool {
            claim: claim.clone(),
            lease_token,
            inference_id: Uuid::new_v4(),
            request_id: id,
            requester: owner,
            binding: binding.clone(),
            call: call.clone(),
            continuation: Value::Null,
        };
        let record = encryption.encrypt(&serde_json::to_string(&parked)?);
        sqlx::query("UPDATE public.work_attempts SET data=data||$2 WHERE id=$1")
            .bind(claim.attempt_id)
            .bind(json!({"native_wait":{"request_id":id,"record":record}}))
            .execute(&mut *tx)
            .await?;
        if choice == "approve" {
            // The leased attempt is waiting for its human even before a restart
            // converts the hold into a durable, unleased pause.
            use crate::app::orchestration::work::native_read;
            let ids = [claim.work_id];
            let viewer = native_read::Scope {
                user: owner,
                global: false,
            };
            let activity = native_read::activity(&mut tx, viewer, &ids).await?;
            let workflow = native_read::inspect_workflow_work_items(&mut tx, &ids).await?;
            for state in [&activity[0]["operational"], &workflow[&claim.work_id]] {
                assert_eq!(state["operational_state"], "WAITING");
                assert_eq!(
                    state["waits"],
                    json!([{"kind":"APPROVAL","status":"PENDING"}])
                );
            }
            assert!(!activity[0].to_string().contains(&id.to_string()));
            let mut resumed = tx.begin().await?;
            crate::app::orchestration::work::execution::checkpoint::clear_wait(&mut resumed, claim.attempt_id, id)
                .await?;
            let activity = native_read::activity(&mut resumed, viewer, &ids).await?;
            assert_eq!(activity[0]["operational"]["operational_state"], "RUNNING");
            assert!(
                activity[0]["operational"]["waits"]
                    .as_array()
                    .unwrap()
                    .is_empty()
            );
            resumed.rollback().await?;
            assert!(matches!(
                authorization_read::answer(
                    &mut tx,
                    Some(&encryption),
                    scope(),
                    &actor,
                    id,
                    true,
                    false
                )
                .await,
                Err(InferenceError::Forbidden)
            ));
            sqlx::query("INSERT INTO public.role_privileges (role_id,privilege_id)
                 SELECT $1,id FROM public.privileges WHERE code IN ('PERMISSION_DECIDE','PERMISSION_REVOKE')")
                .bind(role).execute(&mut *tx).await?;
        }
        match choice {
            "expire" => {
                sqlx::query("UPDATE public.service_action_authorizations SET expires_at=now()-interval '1 second' WHERE id=$1")
                .bind(id).execute(&mut *tx).await?;
            }
            "cancel" => assert_eq!(
                authorization_read::cancel(&mut tx, Some(&encryption), scope(), &actor, id).await?,
                Some(true)
            ),
            _ => assert_eq!(
                authorization_read::answer(
                    &mut tx,
                    Some(&encryption),
                    scope(),
                    &actor,
                    id,
                    choice == "approve",
                    false
                )
                .await?,
                Some(true)
            ),
        }
        if choice == "approve" {
            let mut probe = tx.begin().await?;
            sqlx::query("UPDATE public.service_action_authorizations SET expires_at=now()-interval '1 second' WHERE id=$1")
                .bind(id).execute(&mut *probe).await?;
            assert!(!native::pending(&mut probe, id).await?);
            assert!(sqlx::query_scalar::<_,bool>("SELECT status='expired' AND encrypted_arguments IS NULL AND notification_due_at IS NULL
                AND finished_at IS NOT NULL AND wake_due_at=finished_at FROM public.service_action_authorizations WHERE id=$1")
                .bind(id).fetch_one(&mut *probe).await?);
            probe.rollback().await?;
        }
        assert!(!native::pending(&mut tx, id).await?);
        if choice == "expire" {
            assert!(sqlx::query_scalar::<_,bool>("SELECT status='expired' AND encrypted_arguments IS NULL AND notification_due_at IS NULL
                AND finished_at IS NOT NULL AND wake_due_at=finished_at FROM public.service_action_authorizations WHERE id=$1")
                .bind(id).fetch_one(&mut *tx).await?);
        }
        if choice == "approve" {
            let mut probe = tx.begin().await?;
            for _ in 0..2 {
                native::invalidate_work(&mut probe, claim.work_id).await?;
                let invalidated:bool=sqlx::query_scalar("SELECT status='invalidated' AND encrypted_arguments IS NULL
                    AND notification_due_at IS NULL AND wake_due_at IS NOT NULL AND finished_at IS NOT NULL
                    FROM public.service_action_authorizations WHERE id=$1").bind(id).fetch_one(&mut *probe).await?;
                assert!(invalidated);
            }
            assert!(matches!(
                native::resume(&mut probe, &ctx, &binding, &call, id, &encryption).await?,
                Outcome::Rejected(_)
            ));
            probe.rollback().await?;
        }
        let mut changed = call.clone();
        changed.arguments.insert(filter.into(), json!("forged"));
        assert!(
            native::resume(&mut tx, &ctx, &binding, &changed, id, &encryption)
                .await
                .is_err()
        );
        if choice == "approve" {
            let mut probe = tx.begin().await?;
            sqlx::query("UPDATE public.connections SET active=false WHERE id=$1")
                .bind(connection)
                .execute(&mut *probe)
                .await?;
            assert!(
                native::resume(&mut probe, &ctx, &binding, &call, id, &encryption)
                    .await
                    .is_err()
            );
            probe.rollback().await?;
            let mut switched = call.clone();
            switched.operation_id = Uuid::new_v4();
            assert!(
                native::resume(&mut tx, &ctx, &binding, &switched, id, &encryption)
                    .await
                    .is_err()
            );
        }
        let outcome = native::resume(&mut tx, &ctx, &binding, &call, id, &encryption).await?;
        match outcome {
            Outcome::Completed(value) if choice == "approve" => {
                native::verify_approved_receipt(
                    &mut tx,
                    &ctx,
                    &binding,
                    &call,
                    id,
                    &encryption,
                    &value,
                )
                .await?;
                assert!(
                    native::verify_approved_receipt(
                        &mut tx,
                        &ctx,
                        &binding,
                        &call,
                        id,
                        &encryption,
                        &json!("forged")
                    )
                    .await
                    .is_err()
                );
            }
            Outcome::Rejected(_) if choice == "deny" => {
                // A model can propose another identifier on a later turn.
                // A human denial must not trigger the same prompt again.
                let mut repeated = call.clone();
                repeated.operation_id = Uuid::new_v4();
                repeated.turn_id = Uuid::new_v4();
                repeated.tool_call_id = "another-model-turn".into();
                let Outcome::Rejected(message) =
                    native::invoke_with_approval(&mut tx, &ctx, &binding, &repeated, &encryption)
                        .await?
                else {
                    panic!("A fresh provider turn bypassed the user's directory refusal");
                };
                native::verify_receipt_with_key(
                    &mut tx,
                    &ctx,
                    &binding,
                    &repeated,
                    &message,
                    Some(&encryption),
                )
                .await?;
                repeated
                    .arguments
                    .insert(filter.into(), json!("different scope"));
                repeated.operation_id = Uuid::new_v4();
                assert!(matches!(
                    native::invoke_with_approval(&mut tx, &ctx, &binding, &repeated, &encryption)
                        .await?,
                    Outcome::ApprovalRequired(_)
                ));
            }
            Outcome::Rejected(_) if choice != "approve" => (),
            _ => panic!("unexpected resolution of {choice}"),
        }
    }
    tx.rollback().await?;
    Ok(())
}

async fn goal_directory_receipts(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    context: &Context,
    agent: i32,
    files: i32,
) -> Result<(), Box<dyn std::error::Error>> {
    use crate::app::mcp::{native::ToolReceipt, seed_goal};
    let key = Encryption::from_master_key(Some("synthetic goal receipt key for testing"), false)?;
    let mut probe = tx.begin().await?;
    let (other, _) = seed_work(&mut probe, WorkDriver::Internal).await?;
    let (goal, cycle) = seed_goal(&mut probe, other.agent_id).await?;
    // Inside an open window, replay must not move next_cycle_at forward.
    let turn_id = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO public.llm_calls
         (id,agent_id,provider_name,provider_code,requested_model,effective_model,status,stream,
          request_messages,prompt,system_prompt,response_text,reasoning,tool_calls,usage,
          input_tokens,output_tokens,total_tokens,cache_read_tokens,cache_write_tokens,
          reasoning_tokens,started_at,duration,created_at,updated_at)
         VALUES($1,$2,'Synthetic','synthetic','test','test','running',false,
             '[]','','','','','[]','{}',0,0,0,0,0,0,'2026-01-05 11:00:00+00',0,now(),now())",
    )
    .bind(turn_id)
    .bind(agent)
    .execute(&mut *probe)
    .await?;
    sqlx::query(
        "UPDATE public.goals SET next_cycle_at='2026-01-05 08:00:00+00',
            schedule_enabled=true,schedule=$2 WHERE id=$1",
    )
    .bind(goal)
    .bind(json!([{"weekdays":[0,1,2,3,4,5,6],"start_time":"00:00","end_time":"23:59"}]))
    .execute(&mut *probe)
    .await?;
    sqlx::query(
        "INSERT INTO public.services(code,label,description,connection_schema)
         VALUES('goal','Goal','','{}') ON CONFLICT(code) DO NOTHING",
    )
    .execute(&mut *probe)
    .await?;
    let account: i32 = sqlx::query_scalar(
        "INSERT INTO public.connections(service_id,agent_id,active)
         SELECT id,$1,true FROM public.services WHERE code='goal' RETURNING id",
    )
    .bind(agent)
    .fetch_one(&mut *probe)
    .await?;
    sqlx::query(
        "INSERT INTO public.connection_params(connection_id,param_name,param_value)
         VALUES($1,'services.management_scope','all')",
    )
    .bind(account)
    .execute(&mut *probe)
    .await?;
    let definitions = catalogue(&mut probe, context).await?;
    let mut receipts = Vec::new();
    for (name, uri) in [
        ("file_list", format!("galaris://goal/{goal}/cycles/")),
        ("file_info", format!("galaris://goal_cycle/{cycle}")),
        ("file_read", format!("galaris://goal/{goal}")),
        ("file_read", format!("galaris://goal_cycle/{cycle}")),
    ] {
        let def = definitions.iter().find(|def| def.name == name).unwrap();
        let call = EffectCall {
            turn_id,
            operation_id: Uuid::new_v4(),
            tool_call_id: name.into(),
            tool_name: name.into(),
            policy: def.policy,
            arguments: json!({"uri":uri}).as_object().unwrap().clone(),
        };
        let Outcome::Completed(content) = invoke(&mut probe, context, &def.binding, &call).await?
        else {
            panic!("Expected an authorized {name} on {uri}");
        };
        let page: Value = serde_json::from_str(content.as_str().unwrap())?;
        assert_eq!(page["uri"], uri);
        if name == "file_read" && uri.starts_with("galaris://goal/") {
            let body: Value = serde_json::from_str(page["content"].as_str().unwrap())?;
            assert_eq!(body["next_cycle_at"], "2026-01-05T11:00:00Z");
        }
        let receipt = ToolReceipt {
            catalogue_change: None,
            observed_references: None, memory_query: None,
            attachment: None,
            call,
            binding: def.binding.clone(),
            content,
            rejected: false,
            approval: None,
        };
        receipt.verify(&mut probe, context, &key).await?;
        receipts.push(receipt);
    }
    // Both the File Sharing binding and the Goal delegation must still be live.
    let mut mismatched = receipts[2].clone();
    mismatched.binding = receipts[1].binding.clone();
    assert!(mismatched.verify(&mut probe, context, &key).await.is_err());
    for id in [files, account] {
        let mut revoked = probe.begin().await?;
        sqlx::query("UPDATE public.connections SET active=false WHERE id=$1")
            .bind(id)
            .execute(&mut *revoked)
            .await?;
        for receipt in &receipts {
            assert!(receipt.verify(&mut revoked, context, &key).await.is_err());
        }
        revoked.rollback().await?;
    }
    sqlx::query("UPDATE public.goals SET deleted_at=now() WHERE id=$1")
        .bind(goal)
        .execute(&mut *probe)
        .await?;
    for receipt in receipts {
        assert!(receipt.verify(&mut probe, context, &key).await.is_err());
        assert!(matches!(
            invoke(&mut probe, context, &receipt.binding, &receipt.call).await?,
            Outcome::Rejected(_)
        ));
    }
    probe.rollback().await?;
    Ok(())
}

#[tokio::test]
#[ignore = "requires the synchronized disposable Rust integration database"]
async fn postgres_work_documentation_reads_require_both_accounts_and_bound_source()
-> Result<(), Box<dyn std::error::Error>> {
    use crate::app::{documentation::Snapshots, mcp::native::with_documentation};
    let settings = Settings::from_env()?;
    assert_eq!(settings.app_env, "test");
    assert_eq!(settings.database.name, "rust_test");
    let pool = database::pool(&settings.database);
    let mut tx = pool.begin().await?;
    let (claim, lease_token) = seed_work(&mut tx, WorkDriver::Internal).await?;
    let agent = claim.agent_id;
    let owner = authorize_work(&mut tx, &claim)
        .await?
        .requester_user_id
        .unwrap();
    let context = Context::Work { claim, lease_token };
    without_inherited_skills(&mut tx, &context, agent).await?;
    let corpus = Snapshots::fixture(
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("app/mcp/tests/fixtures/documentation"),
        false,
    );
    let mut accounts = vec![];
    for code in ["galaris", "file_sharing"] {
        accounts.push(
            sqlx::query_scalar::<_, i32>(
                "INSERT INTO public.connections(service_id,agent_id,active)
             SELECT id,$1,true FROM public.services WHERE code=$2 RETURNING id",
            )
            .bind(agent)
            .bind(code)
            .fetch_one(&mut *tx)
            .await?,
        );
    }
    // Native discovery works without a documentation corpus or Document role.
    let tools = catalogue(&mut tx, &context).await?;
    assert_eq!(tools.iter().map(|def| def.name.as_str()).collect::<Vec<_>>(), ["file_schemes","file_search"]);
    with_documentation(corpus, async {
        let definitions = catalogue(&mut tx, &context).await?;
        let source = "galaris://documentation/docs/fr/README.md";
        let mut receipts = vec![];
        for (name, args, contains) in [
            ("documentation_catalog", json!({}), source),
            ("file_info", json!({"uri":source}), "README.md"),
            ("file_list",json!({"uri":"galaris://","max_entries":1}),"galaris://agent/"),
            ("file_list",json!({"uri":"galaris://","max_entries":1,"cursor":"1"}),"galaris://documentation/"),
            (
                "file_list",
                json!({"uri":"galaris://documentation/docs/fr/"}),
                "README.md",
            ),
            ("file_read", json!({"uri":source}), "Arcturus"),
        ] {
            let definition = definitions.iter().find(|def| def.name == name).unwrap();
            let call = EffectCall {
                turn_id: Uuid::new_v4(),
                operation_id: Uuid::new_v4(),
                tool_call_id: name.into(),
                tool_name: name.into(),
                policy: definition.policy,
                arguments: args.as_object().unwrap().clone(),
            };
            let Outcome::Completed(value) =
                invoke(&mut tx, &context, &definition.binding, &call).await.unwrap_or_else(|error| panic!("dispatch {name} {:?}: {error:?}",call.arguments.get("uri")))
            else {
                panic!("{name}")
            };
            assert!(value.as_str().unwrap().contains(contains));
            verify_receipt(&mut tx, &context, &definition.binding, &call, &value).await.unwrap_or_else(|error| panic!("verify {name} {:?}: {error:?}",call.arguments.get("uri")));
            receipts.push((&definition.binding, call, value));
        }
        sqlx::query("UPDATE public.connections SET active=false WHERE id=$1")
            .bind(accounts[0])
            .execute(&mut *tx)
            .await?;
        for (binding, call, value) in receipts {
            assert!(
                verify_receipt(&mut tx, &context, binding, &call, &value)
                    .await
                    .is_err()
            );
        }
        let visible = catalogue(&mut tx, &context).await?;
        assert!(visible.iter().any(|def| def.name == "file_list"));
        Box::pin(goal_directory_receipts(&mut tx, &context, agent, accounts[1])).await?;
        // File Sharing has its own live directory grant. Agent metadata is
        // professional only. JSON offsets count characters, sizes count bytes.
        {
            let mut probe=tx.begin().await?;
            let (other,_) = seed_work(&mut probe,WorkDriver::Internal).await?;
            sqlx::query("UPDATE public.work SET requester_agent_id=$1 WHERE id=$2")
                .bind(agent).bind(other.work_id).execute(&mut *probe).await?;
            let work_uri=format!("galaris://work/{}",other.work_id);
            sqlx::query("UPDATE public.agents SET job_description='<p>Été</p>' WHERE id=$1")
                .bind(other.agent_id).execute(&mut *probe).await?;
            let uri=format!("galaris://agent/{}",other.agent_id);
            let mut outputs=Vec::new();
            for (name,args) in [
                ("file_list",json!({"uri":"galaris://agent/","max_entries":1})),
                ("file_info",json!({"uri":uri})),
                ("file_read",json!({"uri":uri})),
                ("file_read",json!({"uri":uri,"offset":2,"max_chars":4})),
                ("file_read",json!({"uri":work_uri})),
                ("file_search",json!({"uri":"galaris://work/","query":"Synthetic Work"})),
            ] {
                let def=visible.iter().find(|def|def.name==name).unwrap();
                let call=EffectCall{turn_id:Uuid::new_v4(),operation_id:Uuid::new_v4(),tool_call_id:name.into(),
                    tool_name:name.into(),policy:def.policy,arguments:args.as_object().unwrap().clone()};
                let Outcome::Completed(value)=invoke(&mut probe,&context,&def.binding,&call).await? else {panic!("{name}")};
                verify_receipt(&mut probe,&context,&def.binding,&call,&value).await?;
                outputs.push((serde_json::from_str::<Value>(value.as_str().unwrap())?,&def.binding,call,value));
            }
            assert_eq!(outputs[0].0["next_cursor"],"1");
            let (full,binding,call,value)=&outputs[2];
            let body=full["content"].as_str().unwrap();
            assert_eq!(outputs[1].0["size"],body.len());
            assert_eq!(full["total"],body.chars().count());
            let payload:Value=serde_json::from_str(body)?;
            assert_eq!(payload["job_description"],"<p>Été</p>");
            assert!(payload.get("user_id").is_none());
            assert_eq!(outputs[3].0["content"],body.chars().skip(2).take(4).collect::<String>());
            assert_eq!(outputs[3].0["next_offset"],6);
            let (page,work_binding,work_call,work_value)=&outputs[4];
            let snapshot:Value=serde_json::from_str(page["content"].as_str().unwrap())?;
            assert_eq!(snapshot["resource_uri"],work_uri);
            assert_eq!(snapshot["label"],"Synthetic Work");
            let (hits,search_binding,search_call,search_value)=&outputs[5];
            assert!(hits["hits"].as_array().unwrap().iter().any(|hit|hit["resource"]["uri"]==work_uri));
            let mut revoked=probe.begin().await?;
            sqlx::query("UPDATE public.connections SET active=false WHERE id=$1")
                .bind(accounts[1]).execute(&mut *revoked).await?;
            assert!(verify_receipt(&mut revoked,&context,binding,call,value).await.is_err());
            assert!(verify_receipt(&mut revoked,&context,work_binding,work_call,work_value).await.is_err());
            revoked.rollback().await?;
            // The caller can still read agent profiles, but the Work now belongs
            // solely to its assigned agent. Never reuse the requester's receipt.
            sqlx::query("UPDATE public.work SET requester_agent_id=NULL WHERE id=$1")
                .bind(other.work_id).execute(&mut *probe).await?;
            assert!(verify_receipt(&mut probe,&context,search_binding,search_call,search_value).await.is_err());
            assert!(verify_receipt(&mut probe,&context,work_binding,work_call,work_value).await.is_err());
            assert!(matches!(invoke(&mut probe,&context,work_binding,work_call).await?,Outcome::Rejected(_)));
            verify_receipt(&mut probe,&context,binding,call,value).await?;
            sqlx::query("UPDATE public.agents SET deleted_at=now() WHERE id=$1")
                .bind(other.agent_id).execute(&mut *probe).await?;
            assert!(verify_receipt(&mut probe,&context,binding,call,value).await.is_err());
            assert!(matches!(invoke(&mut probe,&context,binding,call).await?,Outcome::Rejected(_)));
            probe.rollback().await?;
        }
        // A live File Sharing grant still permits Documents. Replaying a packaged
        // documentation read requires its separate, now revoked, Galaris grant.
        let role:i32=sqlx::query_scalar("INSERT INTO public.roles(code) VALUES ($1) RETURNING id")
            .bind(format!("docs-{}",Uuid::new_v4())).fetch_one(&mut *tx).await?;
        sqlx::query("INSERT INTO public.assignments (user_id,role_id,is_default) VALUES ($1,$2,true)").bind(owner).bind(role).execute(&mut *tx).await?;
        #[cfg(target_os = "linux")]
        Box::pin(private_files::exercise(&mut tx, &context, role, accounts[1])).await?;
        {
            let mut probe = tx.begin().await?;
            sqlx::query("INSERT INTO public.role_privileges(role_id,privilege_id) SELECT $1,id FROM public.privileges WHERE code='MEMORY_ACCESS'")
                .bind(role).execute(&mut *probe).await?;
            let id = crate::app::memory::seed_private_text(&mut probe,agent,"<p>Quartzpetal</p>").await?;
            let def = visible.iter().find(|def|def.name=="file_read").unwrap();
            let call = EffectCall { turn_id:Uuid::new_v4(),operation_id:Uuid::new_v4(),
                tool_call_id:"memory".into(),tool_name:def.name.clone(),policy:def.policy,
                arguments:json!({"uri":format!("memory://{id}")}).as_object().unwrap().clone() };
            let Outcome::Completed(value) = invoke(&mut probe,&context,&def.binding,&call).await? else {panic!("read memory")};
            assert!(value.as_str().unwrap().contains("Quartzpetal"));
            verify_receipt(&mut probe,&context,&def.binding,&call,&value).await?;
            let usage: (i32,i64) = sqlx::query_as("SELECT access_count,(SELECT count(*) FROM public.memory_usages WHERE item_id=$1 AND work_id IS NOT NULL AND access_kind='read') FROM public.memory_items WHERE id=$1")
                .bind(id).fetch_one(&mut *probe).await?;
            assert_eq!(usage,(1,1));
            sqlx::query("UPDATE public.memory_items SET deleted_at=now() WHERE id=$1")
                .bind(id).execute(&mut *probe).await?;
            assert!(verify_receipt(&mut probe,&context,&def.binding,&call,&value).await.is_err());
            probe.rollback().await?;
        }
        sqlx::query("INSERT INTO public.role_privileges(role_id,privilege_id) SELECT $1,id FROM public.privileges WHERE code='DOCUMENT_ACCESS'").bind(role).execute(&mut *tx).await?;
        {
            assert!(visible.iter().all(|d| d.name!="file_create"));
            let mut probe=tx.begin().await?;
            sqlx::query("INSERT INTO public.connection_function_state(connection_id,function_name,enabled,state) VALUES($1,'file_create',true,'enabled')")
                .bind(accounts[1]).execute(&mut *probe).await?;
            let create=catalogue(&mut probe,&context).await?.into_iter().find(|def|def.name=="file_create").unwrap();
            let make_call=|name:&str,policy,args:Value|EffectCall{turn_id:Uuid::new_v4(),operation_id:Uuid::new_v4(),tool_call_id:name.into(),tool_name:name.into(),policy,arguments:args.as_object().unwrap().clone()};
            let bad=make_call("file_create",create.policy,json!({"path":"data://","content":"{"}));
            assert!(matches!(invoke(&mut probe,&context,&create.binding,&bad).await?,Outcome::Rejected(_)));
            let content=r#"[0.1,0.2]"#;
            let call=make_call("file_create",create.policy,json!({"path":"data://","content":content,"name":"Mesure"}));
            let Outcome::Completed(value)=invoke(&mut probe,&context,&create.binding,&call).await? else{panic!("creation failed")};
            let receipt:Value=serde_json::from_str(value.as_str().unwrap())?;
            assert_eq!(receipt["size"],content.len());
            verify_receipt(&mut probe,&context,&create.binding,&call,&value).await?;
            assert!(invoke(&mut probe,&context,&create.binding,&call).await.is_err());
            let uri=receipt["uri"].as_str().unwrap();
            let linked:bool=sqlx::query_scalar("SELECT EXISTS(SELECT FROM public.work w JOIN public.documents d ON d.id=substr($1,8)::uuid JOIN public.document_revisions r ON r.document_id=d.id WHERE w.data#>>'{working_set,resources,0,reference}'=$1 AND d.owner_agent_id=$2 AND r.author_agent_id=$2 AND r.author_user_id IS NULL)").bind(uri).bind(agent).fetch_one(&mut *probe).await?;
            assert!(linked);
            let def=visible.iter().find(|d|d.name=="file_read").unwrap();
            let read=make_call("file_read",def.policy,json!({"uri":uri}));
            let Outcome::Completed(page)=invoke(&mut probe,&context,&def.binding,&read).await? else {panic!("read failed")};
            assert_eq!(serde_json::from_str::<Value>(page.as_str().unwrap())?["content"],content);
            assert!(crate::app::document::work_files::read(&mut probe,owner,agent,Uuid::new_v4(),"file_read",json!({"uri":uri}),true).await.is_err());
            let html="<h1>Équipe</h1><p>Rapport</p>";
            let new_text=make_call("file_create",create.policy,json!({"path":"document://","name":"Agenda","content":html}));
            let Outcome::Completed(created)=invoke(&mut probe,&context,&create.binding,&new_text).await? else{panic!("text creation failed")};
            verify_receipt(&mut probe,&context,&create.binding,&new_text,&created).await?;
            let result:Value=serde_json::from_str(created.as_str().unwrap())?;
            let text_uri=result["uri"].as_str().unwrap();
            assert!(text_uri.starts_with("document://"));
            let read_text=make_call("file_read",def.policy,json!({"uri":text_uri}));
            let Outcome::Completed(page)=invoke(&mut probe,&context,&def.binding,&read_text).await? else {panic!("text read failed")};
            assert_eq!(serde_json::from_str::<Value>(page.as_str().unwrap())?["content"],html);
            assert!(crate::app::document::work_files::read(&mut probe,owner,agent,Uuid::new_v4(),"file_read",json!({"uri":text_uri}),true).await.is_err());
            let search=catalogue(&mut probe,&context).await?.into_iter().find(|def|def.name=="file_search").unwrap();
            for mode in ["text","semantic"]{
                let find=make_call("file_search",search.policy,json!({"uri":uri,"mode":mode,"query":"0.2"}));
                let Outcome::Completed(hits)=invoke(&mut probe,&context,&search.binding,&find).await? else{panic!("missing Data search")};
                let ranked:Value=serde_json::from_str(hits.as_str().unwrap())?;
                assert_eq!(ranked["degraded"],mode=="semantic");
                assert_eq!(ranked["hits"][0]["passages"][0]["json_pointer"],"/1");
                assert_eq!(ranked["hits"][0]["passages"][0]["source_revision"],1);
                verify_receipt(&mut probe,&context,&search.binding,&find,&hits).await?;
            }
            let query=catalogue(&mut probe,&context).await?.into_iter().find(|def|def.name=="dataset_query").unwrap();
            let request=|rev:i32|make_call("dataset_query",query.policy,json!({"uri":uri,"query":{"expected_revision":rev,"aggregates":[{"name":"total","op":"sum","path":""}]}}));
            let select=request(1);
            let Outcome::Completed(result)=invoke(&mut probe,&context,&query.binding,&select).await? else{panic!("query failed")};
            assert_eq!(serde_json::from_str::<Value>(result.as_str().unwrap())?["aggregates"]["total"]["value"],"0.3");
            assert!(matches!(invoke(&mut probe,&context,&query.binding,&request(2)).await?,Outcome::Rejected(_)));
            sqlx::query("UPDATE public.documents SET revision=revision+1 WHERE id=substr($1,8)::uuid")
                .bind(uri).execute(&mut *probe).await?;
            assert!(matches!(invoke(&mut probe,&context,&query.binding,&request(1)).await?,Outcome::Rejected(_)));
            verify_receipt(&mut probe,&context,&query.binding,&select,&result).await?;
            sqlx::query("UPDATE public.connections SET active=false WHERE id=$1").bind(accounts[1]).execute(&mut *probe).await?;
            assert!(verify_receipt(&mut probe,&context,&query.binding,&select,&result).await.is_err());
            assert!(verify_receipt(&mut probe,&context,&create.binding,&call,&value).await.is_err());
            probe.rollback().await?;
        }
        let folder=Uuid::new_v4();
        let document=Uuid::new_v4();
        let sharing=Uuid::new_v4();
        sqlx::query("INSERT INTO public.share_configs(id,resource_kind) VALUES($1,'document'),($2,'document')").bind(folder).bind(sharing).execute(&mut *tx).await?;
        sqlx::query("INSERT INTO public.document_tags(id,user_id,name,share_id,share_kind) VALUES($1,$2,'Sources',$1,'document')").bind(folder).bind(owner).execute(&mut *tx).await?;
        let content="<p>Été</p><p>Second</p>";
        sqlx::query("INSERT INTO public.documents(id,share_id,share_kind,title,owner_user_id,provider_code,resource_id,content,content_hash,size_bytes,created_by,document_format,media_type,content_profile_version)
            VALUES($1,$2,'document','Calendrier',$3,'native',$4,$5,$6,$7,$3,'text','text/html',1)")
            .bind(document).bind(sharing).bind(owner).bind(document.to_string()).bind(content)
            .bind(hex::encode(<sha2::Sha256 as sha2::Digest>::digest(content.as_bytes()))).bind(content.len() as i64).execute(&mut *tx).await?;
        sqlx::query("INSERT INTO public.document_tag_assignments(id,tag_id,document_id) VALUES(gen_random_uuid(),$1,$2)").bind(folder).bind(document).execute(&mut *tx).await?;
        sqlx::query("INSERT INTO public.share_grants(id,share_id,agent_id,can_write) VALUES(gen_random_uuid(),$1,$2,false)").bind(sharing).bind(agent).execute(&mut *tx).await?;
        let uri=format!("document://{document}");
        Box::pin(memory::document_reference(&mut tx,&context,agent,document,sharing)).await?;
        {
            let mut probe=tx.begin().await?;
            let account:i32=sqlx::query_scalar("INSERT INTO public.connections(service_id,agent_id,active) SELECT id,$1,true FROM public.services WHERE code='document' RETURNING id")
                .bind(agent).fetch_one(&mut *probe).await?;
            let name="document_analysis_get";
            sqlx::query("INSERT INTO public.connection_params(connection_id,param_name,param_value) VALUES($1,'services.management_scope','personal')").bind(account).execute(&mut *probe).await?;
            let analysis=Uuid::new_v4();
            sqlx::query("INSERT INTO public.llm_document_analyses(id,agent_id,input,status,checkpoint,output,created_at,updated_at)
                SELECT $1,$2,jsonb_build_object('uri',$3::text,'revision',d.revision),'success',jsonb_build_object('source_sha256',d.content_hash,'private','hidden-checkpoint'),
                jsonb_build_object('answer','Synthetic evidence'),now(),now() FROM public.documents d WHERE d.id=$4")
                .bind(analysis).bind(agent).bind(&uri).bind(document).execute(&mut *probe).await?;
            let definitions=catalogue(&mut probe,&context).await?;
            let def=definitions.iter().find(|d|d.name==name).expect("analysis capability");
            let call=EffectCall{turn_id:Uuid::new_v4(),operation_id:Uuid::new_v4(),tool_call_id:name.into(),tool_name:name.into(),policy:def.policy,arguments:json!({"run_id":analysis}).as_object().unwrap().clone()};
            let Outcome::Completed(value)=invoke(&mut probe,&context,&def.binding,&call).await? else{panic!("missing analysis")};
            assert_eq!(value["output"]["answer"],"Synthetic evidence");
            assert_eq!(value["source_uri"],uri);
            assert!(!value.to_string().contains("hidden-checkpoint"));
            verify_receipt(&mut probe,&context,&def.binding,&call,&value).await?;
            for sql in [
                "UPDATE public.documents SET revision=revision+1 WHERE id=$1",
                "UPDATE public.documents SET content='other' WHERE id=$1",
                "DELETE FROM public.share_grants WHERE share_id=(SELECT share_id FROM public.documents WHERE id=$1)"
            ]{
                let mut stale=probe.begin().await?;
                sqlx::query(sql).bind(document).execute(&mut *stale).await?;
                assert!(verify_receipt(&mut stale,&context,&def.binding,&call,&value).await.is_err());
                stale.rollback().await?;
            }
            // A saved content revision remains readable across edits. A draft,
            // changed historical bytes or a revoked share must not authorize it.
            let mut history=probe.begin().await?;
            sqlx::query("INSERT INTO public.document_revisions(id,document_id,revision,provider_code,
                resource_id,content,content_hash,document_content_version,content_type,media_type,title)
                SELECT gen_random_uuid(),id,revision,provider_code,resource_id,content,content_hash,true,
                    'text',media_type,title FROM public.documents WHERE id=$1")
                .bind(document).execute(&mut *history).await?;
            sqlx::query("UPDATE public.documents SET revision=revision+1,content='new',
                content_hash=encode(sha256(convert_to('new','UTF8')),'hex') WHERE id=$1")
                .bind(document).execute(&mut *history).await?;
            verify_receipt(&mut history,&context,&def.binding,&call,&value).await?;
            let pinned=json!({"uri":uri,"revision":1});
            let page=crate::app::document::work_files::read(
                &mut history,owner,agent,Uuid::new_v4(),"file_read",pinned.clone(),false
            ).await?;
            assert_eq!(page["revision"],1);
            assert!(page["content"].as_str().unwrap().contains("Été"));
            for sql in [
                "UPDATE public.document_revisions SET document_content_version=false WHERE document_id=$1",
                "UPDATE public.document_revisions SET content='other' WHERE document_id=$1",
                "DELETE FROM public.share_grants WHERE share_id=(SELECT share_id FROM public.documents WHERE id=$1)"
            ] {
                let mut stale=history.begin().await?;
                sqlx::query(sql).bind(document).execute(&mut *stale).await?;
                assert!(crate::app::document::work_files::read(
                    &mut stale,owner,agent,Uuid::new_v4(),"file_read",pinned.clone(),false
                ).await.is_err());
                assert!(verify_receipt(&mut stale,&context,&def.binding,&call,&value).await.is_err());
                stale.rollback().await?;
            }
            history.rollback().await?;
            sqlx::query("UPDATE public.connections SET active=false WHERE id=$1").bind(account).execute(&mut *probe).await?;
            assert!(verify_receipt(&mut probe,&context,&def.binding,&call,&value).await.is_err());
            probe.rollback().await?;
        }
        sqlx::query("UPDATE public.documents SET search_text='Été Second' WHERE id=$1").bind(document).execute(&mut *tx).await?;
        let discover=catalogue(&mut tx,&context).await?;
        let search = discover.iter().find(|d| d.name=="file_search").unwrap();
        let folder_uri = format!("document://folders/{folder}/");
        for (base, query, mode, expected) in [
            ("document://folders/", "sources", "name", &folder_uri),
            (folder_uri.as_str(), "calendrier", "name", &uri),
            (folder_uri.as_str(), "été", "text", &uri),
        ] {
            let call = EffectCall { turn_id:Uuid::new_v4(), operation_id:Uuid::new_v4(),
                tool_call_id:"scoped-search".into(), tool_name:search.name.clone(), policy:search.policy,
                arguments:json!({"uri":base,"query":query,"mode":mode}).as_object().unwrap().clone() };
            let Outcome::Completed(value) = invoke(&mut tx,&context,&search.binding,&call).await?
                else { panic!("folder search failed") };
            let page:Value=serde_json::from_str(value.as_str().unwrap())?;
            assert_eq!(page["hits"][0]["resource"]["uri"],expected.as_str(),"{page}");
            verify_receipt(&mut tx,&context,&search.binding,&call,&value).await?;
        }
        for (name,args) in [("file_schemes",json!({})),("file_search",json!({"uri":"galaris://work/","query":"synthetic work"})),("file_search",json!({"uri":"document://","query":"calendrier"})),("file_search",json!({"uri":uri,"query":"Été","mode":"text"}))]{
            let def=discover.iter().find(|def|def.name==name).expect(name);
            let call=EffectCall{turn_id:Uuid::new_v4(),operation_id:Uuid::new_v4(),tool_call_id:name.into(),tool_name:name.into(),policy:def.policy,arguments:args.as_object().unwrap().clone()};
            let Outcome::Completed(value)=invoke(&mut tx,&context,&def.binding,&call).await? else{panic!("{name}")};
            let page:Value=serde_json::from_str(value.as_str().unwrap())?;
            verify_receipt(&mut tx,&context,&def.binding,&call,&value).await?;
            if name=="file_schemes"{
                assert_eq!(page["schemes"][0]["scheme"],"document");
                assert!(page["schemes"].as_array().unwrap().iter().any(|s|s["scheme"]=="galaris"));
                assert!(!value.to_string().contains("console://"));
                continue;
            }
            if args["uri"]=="galaris://work/" {
                assert_eq!(page["hits"][0]["resource"]["metadata"]["label"],"Synthetic Work");
                assert_eq!(page["hits"][0]["resource"]["metadata"]["agent_id"],agent);
                continue;
            }
            assert_eq!(page["hits"][0]["resource"]["uri"],uri);
            assert_eq!(page["hits"][0]["excerpt"],if args["mode"]=="text" {"Été Second"} else {""});
            let mut denied=tx.begin().await?;
            sqlx::query("UPDATE public.documents SET title='Renamed' WHERE id=$1")
                .bind(document).execute(&mut *denied).await?;
            verify_receipt(&mut denied,&context,&def.binding,&call,&value).await?;
            sqlx::query("DELETE FROM public.share_grants WHERE share_id=$1").bind(sharing).execute(&mut *denied).await?;
            assert!(verify_receipt(&mut denied,&context,&def.binding,&call,&value).await.is_err());
            let Outcome::Completed(empty)=invoke(&mut denied,&context,&def.binding,&call).await? else{panic!("unavailable search")};
            assert_eq!(serde_json::from_str::<Value>(empty.as_str().unwrap())?["hits"],json!([]));
            denied.rollback().await?;
        }
        let mut pages=Vec::new();
        for (name,args,contains) in [
            ("file_list",json!({"uri":format!("document://folders/{folder}/"),"recursive":false}),"Calendrier"),
            ("file_info",json!({"uri":uri}),"Calendrier"),
            ("file_read",json!({"uri":uri,"max_chars":10}),"Été"),
        ]{
            let definition=visible.iter().find(|def|def.name==name).unwrap();
            let call=EffectCall{turn_id:Uuid::new_v4(),operation_id:Uuid::new_v4(),tool_call_id:name.into(),tool_name:name.into(),policy:definition.policy,arguments:args.as_object().unwrap().clone()};
            let Outcome::Completed(value)=invoke(&mut tx,&context,&definition.binding,&call).await.unwrap_or_else(|error| panic!("dispatch {name} Document: {error:?}")) else{panic!("{name}")};
            let text=value.as_str().unwrap();
            assert!(text.contains(contains)&& !text.contains("Second"));
            if name=="file_info"{assert!(serde_json::from_str::<Value>(text)?["modified_at"].is_null());}
            if name=="file_read"{assert_eq!(serde_json::from_str::<Value>(text)?["next_offset"],1);}
            verify_receipt(&mut tx,&context,&definition.binding,&call,&value).await.unwrap_or_else(|error| panic!("verify {name} Document: {error:?}"));
            pages.push((&definition.binding,call,value));
        }
        let count:i32=sqlx::query_scalar("SELECT access_count FROM public.documents WHERE id=$1").bind(document).fetch_one(&mut *tx).await?;
        assert_eq!(count,1);
        let mut refreshed = tx.begin().await?;
        sqlx::query("UPDATE public.documents SET title='Renamed', revision=revision+1 WHERE id=$1")
            .bind(document).execute(&mut *refreshed).await?;
        for (binding, call, value) in &pages {
            verify_receipt(&mut refreshed, &context, binding, call, value).await?;
        }
        refreshed.rollback().await?;
        sqlx::query("DELETE FROM public.role_privileges WHERE role_id=$1").bind(role).execute(&mut *tx).await?;
        for (binding,call,value) in &pages{
            assert!(verify_receipt(&mut tx,&context,binding,call,value).await.is_err());
        }
        sqlx::query("INSERT INTO public.role_privileges(role_id,privilege_id) SELECT $1,id FROM public.privileges WHERE code='DOCUMENT_ACCESS'").bind(role).execute(&mut *tx).await?;
        sqlx::query("DELETE FROM public.share_grants WHERE share_id=$1").bind(sharing).execute(&mut *tx).await?;
        for (binding,call,value) in pages{
            assert!(verify_receipt(&mut tx,&context,binding,&call,&value).await.is_err());
            assert!(matches!(invoke(&mut tx,&context,binding,&call).await?,Outcome::Rejected(_)));
        }
        Ok::<(), Box<dyn std::error::Error>>(())
    })
    .await?;
    // Data queries remain available independently of the documentation corpus.
    let remaining = catalogue(&mut tx, &context).await?;
    assert_eq!(remaining.iter().map(|d| d.name.as_str()).collect::<Vec<_>>(), ["dataset_query","file_schemes","file_search"]);
    sqlx::query("UPDATE public.connections SET active=false WHERE id=$1")
        .bind(accounts[1]).execute(&mut *tx).await?;
    assert!(catalogue(&mut tx, &context).await?.is_empty());

    // A package can guide an admitted Work even with no Skill management
    // service account. Its text cannot grant any execution capability.
    use crate::app::{mcp::native, skill::runtime};
    let root = std::env::temp_dir().join(format!("work-skill-{}", Uuid::new_v4()));
    let package = root.join("synthetic-guidance");
    std::fs::create_dir_all(&package)?;
    std::fs::write(
        package.join("SKILL.md"),
        "---\nname: synthetic-guidance\ndescription: Read Arcturus guidance\n---\n# Aide\n## Étapes\nInstructions\n### Détail\nTest\n## Autre\nHors périmètre\n",
    )?;
    let result=runtime::with_fixture(root.clone(),async{
        let skill:i32=sqlx::query_scalar("INSERT INTO public.skills(code,label) VALUES('synthetic-guidance','Synthetic') RETURNING id")
            .fetch_one(&mut *tx).await?;
        assert!(catalogue(&mut tx,&context).await?.is_empty());
        sqlx::query("INSERT INTO public.agent_skills(agent_id,skill_id,active) VALUES($1,$2,true)")
            .bind(agent).bind(skill).execute(&mut *tx).await?;
        let definitions=catalogue(&mut tx,&context).await?;
        let [definition]=definitions.as_slice() else{panic!("One assigned read capability expected")};
        assert_eq!(definition.name,"skill_synthetic_guidance_read_file");
        assert!(definition.description.contains("Read Arcturus guidance"));
        assert_eq!(definition.policy,EffectPolicy::Read);
        let bindings=native::sensitive_context(&definitions);
        assert_eq!(bindings.len(),1);
        native::verify_sensitive_context(&mut tx,&context,&bindings).await?;
        let mut call=EffectCall{turn_id:Uuid::new_v4(),operation_id:Uuid::new_v4(),tool_call_id:"skill".into(),
            tool_name:definition.name.clone(),policy:definition.policy,arguments:Default::default()};
        let binding=&definition.binding;
        let Outcome::Completed(files)=invoke(&mut tx,&context,binding,&call).await? else{panic!()};
        assert!(files.as_str().unwrap().contains("SKILL.md"));
        call.arguments.insert("path".into(),json!("../SKILL.md"));
        assert!(matches!(invoke(&mut tx,&context,binding,&call).await?,Outcome::Rejected(_)));
        call.arguments.clear();
        call.arguments.insert("section".into(),json!("Étapes et Autre"));
        let Outcome::Rejected(hint)=invoke(&mut tx,&context,binding,&call).await? else{panic!()};
        let hint=hint.as_str().unwrap();
        assert!(hint.contains("Étapes") && hint.contains("Autre") && !hint.contains("Instructions"));
        verify_receipt(&mut tx,&context,binding,&call,&json!("Section not found. Use an exact Markdown heading.")).await?;
        call.arguments.insert("section".into(),json!("## ÉTAPES"));
        let Outcome::Completed(text)=invoke(&mut tx,&context,binding,&call).await? else{panic!()};
        assert_eq!(text,"## Étapes\nInstructions\n### Détail\nTest\n");
        verify_receipt(&mut tx,&context,binding,&call,&text).await?;
        let mut forged=call.clone();
        forged.tool_name="contact_create".into();
        forged.policy=EffectPolicy::NonIdempotent;
        assert!(invoke(&mut tx,&context,binding,&forged).await.is_err());
        let mut lab=tx.begin().await?;
        sqlx::query("INSERT INTO public.services(code,label,description,connection_schema) VALUES('lab','Lab','','{}') ON CONFLICT(code) DO NOTHING").execute(&mut *lab).await?;
        let lab_account:i32=sqlx::query_scalar("INSERT INTO public.connections(agent_id,service_id,active) SELECT $1,id,true FROM public.services WHERE code='lab' RETURNING id").bind(agent).fetch_one(&mut *lab).await?;
        let definition=catalogue(&mut lab,&context).await?.into_iter().find(|d|d.name=="lab_list").expect("Lab for Work");
        let mut inspect=call.clone();
        inspect.tool_name="lab_list".into();
        inspect.operation_id=Uuid::new_v4();
        inspect.arguments.clear();
        let Outcome::Completed(value)=invoke(&mut lab,&context,&definition.binding,&inspect).await? else{panic!("Lab list")};
        assert_eq!(value["items"].as_array().unwrap().len(),10);
        verify_receipt(&mut lab,&context,&definition.binding,&inspect,&value).await?;
        sqlx::query("INSERT INTO public.connection_function_state(connection_id,function_name,enabled,state) VALUES($1,'lab_list',false,'disabled')")
            .bind(lab_account).execute(&mut *lab).await?;
        assert!(verify_receipt(&mut lab,&context,&definition.binding,&inspect,&value).await.is_err());
        lab.rollback().await?;
        let mut services=tx.begin().await?;
        sqlx::query("INSERT INTO public.services(code,label,description,connection_schema) VALUES('skills','Skills','','{}') ON CONFLICT(code) DO NOTHING")
            .execute(&mut *services).await?;
        let account:i32=sqlx::query_scalar("INSERT INTO public.connections(service_id,agent_id,active)
             SELECT id,$1,true FROM public.services WHERE code='skills' RETURNING id")
             .bind(agent).fetch_one(&mut *services).await?;
        let service_tools=catalogue(&mut services,&context).await?;
        for (name,args,expected) in [
            ("skills_list",json!({}),"galaris://skill/synthetic-guidance/"),
            ("skill_read",json!({"skill_id":skill}),"Instructions"),
        ]{
            let package=service_tools.iter().find(|def|def.name==name).unwrap();
            let mut action=call.clone();
            action.tool_name=name.into();
            action.operation_id=Uuid::new_v4();
            action.arguments=args.as_object().unwrap().clone();
            let Outcome::Completed(value)=invoke(&mut services,&context,&package.binding,&action).await? else{panic!("{name}")};
            assert!(value.as_str().unwrap().contains(expected));
            verify_receipt(&mut services,&context,&package.binding,&action,&value).await?;
            let mut privileged=action.clone();
            privileged.arguments.insert("administration".into(),json!(true));
            assert!(matches!(invoke(&mut services,&context,&package.binding,&privileged).await?,Outcome::Rejected(_)));
            sqlx::query("INSERT INTO public.connection_function_state(connection_id,function_name,enabled,state) VALUES($1,$2,false,'disabled')")
                .bind(account).bind(name).execute(&mut *services).await?;
            assert!(verify_receipt(&mut services,&context,&package.binding,&action,&value).await.is_err());
        }
        // Disabled administration tools do not confer or withdraw runtime assignments.
        verify_receipt(&mut services,&context,binding,&call,&text).await?;
        services.rollback().await?;
        let mut changed=tx.begin().await?;
        sqlx::query("UPDATE public.skills SET revision=revision+1 WHERE id=$1").bind(skill).execute(&mut *changed).await?;
        assert!(native::verify_sensitive_context(&mut changed,&context,&bindings).await.is_err());
        assert!(verify_receipt(&mut changed,&context,binding,&call,&text).await.is_err());
        changed.rollback().await?;
        sqlx::query("UPDATE public.agent_skills SET active=false WHERE skill_id=$1").bind(skill).execute(&mut *tx).await?;
        assert!(native::verify_sensitive_context(&mut tx,&context,&bindings).await.is_err());
        assert!(verify_receipt(&mut tx,&context,binding,&call,&text).await.is_err());
        assert!(catalogue(&mut tx,&context).await?.is_empty());
        Ok::<(),Box<dyn std::error::Error>>(())
    }).await;
    std::fs::remove_dir_all(&root)?;
    result?;
    tx.rollback().await?;
    Ok(())
}

async fn delegated_directory(
    db: &mut Transaction<'_, Postgres>,
    context: &Context,
    caller: i32,
    peer: i32,
    connection: i32,
) -> Result<(), Box<dyn std::error::Error>> {
    let mut tx = db.begin().await?;
    let manager: i32 = sqlx::query_scalar("SELECT user_id FROM public.agents WHERE id=$1")
        .bind(caller)
        .fetch_one(&mut *tx)
        .await?;
    let role: i32 = sqlx::query_scalar("INSERT INTO public.roles(code) VALUES($1) RETURNING id")
        .bind(format!("delegate-{}", Uuid::new_v4()))
        .fetch_one(&mut *tx)
        .await?;
    sqlx::query("INSERT INTO public.assignments(user_id,role_id,is_default) VALUES($1,$2,true)")
        .bind(manager)
        .bind(role)
        .execute(&mut *tx)
        .await?;
    sqlx::query("INSERT INTO public.role_privileges(role_id,privilege_id) SELECT $1,id FROM public.privileges WHERE code='AGENT_EDIT'")
        .bind(role).execute(&mut *tx).await?;
    assert!(
        !catalogue(&mut tx, context)
            .await?
            .iter()
            .any(|d| d.name == "agent_title_list")
    );
    sqlx::query("INSERT INTO public.connection_params(connection_id,param_name,param_value) VALUES($1,'services.management_scope','team')")
        .bind(connection).execute(&mut *tx).await?;
    let titles = catalogue(&mut tx, context).await?;
    assert!(titles.iter().any(|d| d.name == "agent_title_list"));
    assert!(titles.iter().any(|d| d.name == "agent_harness_get"));
    assert!(!titles.iter().any(|d| d.name == "agent_harness_blockers"));
    assert!(
        !titles
            .iter()
            .any(|d| d.name == "agent_group_list" || d.name == "agent_team_list")
    );
    sqlx::query("INSERT INTO public.role_privileges(role_id,privilege_id) SELECT $1,id FROM public.privileges WHERE code IN ('TEAM_ACCESS','WORK_EDIT')")
        .bind(role).execute(&mut *tx).await?;
    let group: i32 = sqlx::query_scalar(
        "INSERT INTO public.agent_groups(name) VALUES('Synthetic team') RETURNING id",
    )
    .fetch_one(&mut *tx)
    .await?;
    sqlx::query("INSERT INTO public.agent_teams(agent_id,team_id) VALUES($1,$3),($2,$3)")
        .bind(caller)
        .bind(peer)
        .bind(group)
        .execute(&mut *tx)
        .await?;
    let all = catalogue(&mut tx, context).await?;
    let binding = |name: &str| &all.iter().find(|def| def.name == name).unwrap().binding;
    let request = |name: &str, args: Value| EffectCall {
        operation_id: Uuid::new_v4(),
        turn_id: Uuid::new_v4(),
        tool_call_id: name.into(),
        tool_name: name.into(),
        arguments: args.as_object().unwrap().clone(),
        policy: crate::app::orchestration::checkpoint::effects::EffectPolicy::Read,
    };
    for name in ["agent_title_list", "agent_group_list", "agent_options"] {
        let read = request(
            name,
            if name == "agent_options" {
                json!({"category":"managers","limit":1})
            } else {
                json!({"limit":1})
            },
        );
        let Outcome::Completed(value) = invoke(&mut tx, context, binding(name), &read).await?
        else {
            panic!()
        };
        assert_eq!(value["items"].as_array().unwrap().len(), 1);
        assert!(value["items"][0]["agent_id"].is_null());
        verify_receipt(&mut tx, context, binding(name), &read, &value).await?;
    }
    for name in ["agent_harness_get", "agent_harness_blockers"] {
        for target in [caller, peer] {
            let call = request(name, json!({"agent_id":target}));
            assert!(matches!(
                invoke(&mut tx, context, binding(name), &call).await?,
                Outcome::Rejected(_)
            ));
        }
    }
    let teams = binding("agent_team_list");
    let membership = |id: i32| request("agent_team_list", json!({"agent_id":id,"limit":500}));
    for id in [caller, peer] {
        assert!(matches!(
            invoke(&mut tx, context, teams, &membership(id)).await?,
            Outcome::Rejected(_)
        ));
    }
    sqlx::query("UPDATE public.agents SET user_id=$1 WHERE id=$2")
        .bind(manager)
        .bind(peer)
        .execute(&mut *tx)
        .await?;
    Box::pin(control::exercise(&mut tx, context, manager)).await?;
    Box::pin(delegated_harnesses(&mut tx, context, peer, role, connection)).await?;
    let read = membership(peer);
    let Outcome::Completed(value) = invoke(&mut tx, context, teams, &read).await? else {
        panic!()
    };
    assert!(
        value["items"]
            .as_array()
            .unwrap()
            .iter()
            .any(|entry| entry["id"] == group && entry["present"] == true)
    );
    verify_receipt(&mut tx, context, teams, &read, &value).await?;
    sqlx::query("DELETE FROM public.agent_teams WHERE agent_id=$1 AND team_id=$2")
        .bind(caller)
        .bind(group)
        .execute(&mut *tx)
        .await?;
    assert!(
        verify_receipt(&mut tx, context, teams, &read, &value)
            .await
            .is_err()
    );
    sqlx::query("UPDATE public.connection_params SET param_value='all' WHERE connection_id=$1 AND param_name='services.management_scope'")
        .bind(connection).execute(&mut *tx).await?;
    assert!(invoke(&mut tx, context, teams, &read).await.is_err());
    tx.rollback().await?;
    Ok(())
}

async fn delegated_harnesses(
    db: &mut Transaction<'_, Postgres>,
    context: &Context,
    peer: i32,
    role: i32,
    connection: i32,
) -> Result<(), Box<dyn std::error::Error>> {
    use crate::app::mcp::native::{
        catalogue_with_approval, invoke_with_approval, verify_receipt_with_key,
    };
    let mut tx = db.begin().await?;
    let encryption =
        Encryption::from_master_key(Some("synthetic admin harness key for testing"), false)?;
    let Context::Work { claim: source, .. } = context else {
        panic!()
    };
    sqlx::query("INSERT INTO public.connections(service_id,agent_id,active) SELECT id,$1,true FROM public.services WHERE code='file_sharing'").bind(source.agent_id).execute(&mut *tx).await?;
    sqlx::query("INSERT INTO public.services(code,label,description,connection_schema) VALUES('galaris','Galaris','','{}') ON CONFLICT(code) DO NOTHING").execute(&mut *tx).await?;
    let inspector:i32=sqlx::query_scalar("INSERT INTO public.connections(service_id,agent_id,active) SELECT id,$1,true FROM public.services WHERE code='galaris' RETURNING id").bind(source.agent_id).fetch_one(&mut *tx).await?;
    sqlx::query("INSERT INTO public.role_privileges(role_id,privilege_id) SELECT $1,id FROM public.privileges WHERE code='LLM_CALL_ACCESS' ON CONFLICT DO NOTHING").bind(role).execute(&mut *tx).await?;
    sqlx::query("INSERT INTO public.connection_function_state(connection_id,function_name,enabled,state) VALUES($1,'llm_calls',true,'ask')").bind(inspector).execute(&mut *tx).await?;
    {
        let mut enabled = tx.begin().await?;
        sqlx::query(
            "UPDATE public.connection_function_state SET state='enabled' WHERE connection_id=$1",
        )
        .bind(inspector)
        .execute(&mut *enabled)
        .await?;
        let definitions = catalogue(&mut enabled, context).await?;
        let item = definitions
            .iter()
            .find(|def| def.name == "llm_calls")
            .expect("enabled trace list");
        let invocation = EffectCall {
            operation_id: Uuid::new_v4(),
            turn_id: Uuid::new_v4(),
            tool_call_id: "trace-list".into(),
            tool_name: item.name.clone(),
            arguments:
                json!({"date_debut":"2020-01-01T00:00:00Z","date_fin":"2020-01-01T00:00:00Z"})
                    .as_object()
                    .unwrap()
                    .clone(),
            policy: EffectPolicy::NonIdempotent,
        };
        let Outcome::Completed(value) = invoke_with_approval(
            &mut enabled,
            context,
            &item.binding,
            &invocation,
            &encryption,
        )
        .await?
        else {
            panic!("expected immediate result")
        };
        assert_eq!(value, "[]");
        verify_receipt_with_key(
            &mut enabled,
            context,
            &item.binding,
            &invocation,
            &value,
            Some(&encryption),
        )
        .await?;
        assert!(
            invoke_with_approval(
                &mut enabled,
                context,
                &item.binding,
                &invocation,
                &encryption
            )
            .await
            .is_err()
        );
        sqlx::query(
            "UPDATE public.connection_function_state SET state='ask' WHERE connection_id=$1",
        )
        .bind(inspector)
        .execute(&mut *enabled)
        .await?;
        assert!(
            verify_receipt_with_key(
                &mut enabled,
                context,
                &item.binding,
                &invocation,
                &value,
                Some(&encryption)
            )
            .await
            .is_err()
        );
        enabled.rollback().await?;
    }
    let all = catalogue_with_approval(&mut tx, context).await?;
    let binding = |name: &str| &all.iter().find(|def| def.name == name).unwrap().binding;
    let request = |name: &str| EffectCall {
        operation_id: Uuid::new_v4(),
        turn_id: Uuid::new_v4(),
        tool_call_id: name.into(),
        tool_name: name.into(),
        arguments: json!({"agent_id":peer}).as_object().unwrap().clone(),
        policy: EffectPolicy::Read,
    };
    let get = binding("agent_harness_get");
    let get_call = request("agent_harness_get");
    let Outcome::Completed(internal) =
        invoke_with_approval(&mut tx, context, get, &get_call, &encryption).await?
    else {
        panic!()
    };
    assert_eq!(internal["agent_id"], peer);
    assert_eq!(internal["internal"], true);
    verify_receipt_with_key(
        &mut tx,
        context,
        get,
        &get_call,
        &internal,
        Some(&encryption),
    )
    .await?;
    let mut malformed = get_call.clone();
    malformed
        .arguments
        .insert("credentials".into(), json!(true));
    assert!(matches!(
        invoke(&mut tx, context, get, &malformed).await?,
        Outcome::Rejected(_)
    ));
    let work: Uuid = sqlx::query_scalar("SELECT id FROM public.work WHERE agent_id=$1")
        .bind(peer)
        .fetch_one(&mut *tx)
        .await?;
    let paused: Uuid = sqlx::query_scalar(
        "INSERT INTO public.work(id,label,ai,cost,agent_id,status,paused)
        VALUES(gen_random_uuid(),'Synthetic paused',true,0,$1,'DISPATCH',true) RETURNING id",
    )
    .bind(peer)
    .fetch_one(&mut *tx)
    .await?;
    let blockers = binding("agent_harness_blockers");
    let blockers_call = request("agent_harness_blockers");
    let Outcome::Completed(items) = invoke(&mut tx, context, blockers, &blockers_call).await?
    else {
        panic!()
    };
    assert_eq!(items["agent_id"], peer);
    assert_eq!(items["active_count"], 1);
    assert_eq!(
        items["active_work_items"],
        json!([{"label":"Synthetic Work","uri":format!("galaris://work/{work}")}])
    );
    assert_eq!(
        items["paused_work_items"],
        json!([{"label":"Synthetic paused","uri":format!("galaris://work/{paused}")}])
    );
    verify_receipt(&mut tx, context, blockers, &blockers_call, &items).await?;
    let mut revoke = tx.begin().await?;
    sqlx::query(
        "DELETE FROM public.role_privileges rp USING public.privileges p WHERE rp.role_id=$1
        AND p.id=rp.privilege_id AND p.code='WORK_EDIT'",
    )
    .bind(role)
    .execute(&mut *revoke)
    .await?;
    assert!(
        verify_receipt(&mut revoke, context, blockers, &blockers_call, &items)
            .await
            .is_err()
    );
    verify_receipt_with_key(
        &mut revoke,
        context,
        get,
        &get_call,
        &internal,
        Some(&encryption),
    )
    .await?;
    revoke.rollback().await?;
    sqlx::query("UPDATE public.work SET label='Changed' WHERE id=$1")
        .bind(paused)
        .execute(&mut *tx)
        .await?;
    verify_receipt(&mut tx, context, blockers, &blockers_call, &items).await?;
    assert_eq!(items["paused_work_items"][0]["label"], "Synthetic paused");
    let mut deleted = tx.begin().await?;
    sqlx::query("UPDATE public.work SET deleted_at=now() WHERE id=$1")
        .bind(paused)
        .execute(&mut *deleted)
        .await?;
    assert!(
        verify_receipt(&mut deleted, context, blockers, &blockers_call, &items)
            .await
            .is_err()
    );
    deleted.rollback().await?;

    let endpoint = Uuid::new_v4();
    sqlx::query("INSERT INTO public.harnesses
        (id,name,provider_code,driver_code,enabled,model,base_url,api_token_encrypted)
        VALUES ($1,$2,'openai_messages','openai_messages',true,'synthetic','https://synthetic.invalid/v1','synthetic-private')")
        .bind(endpoint).bind(format!("Synthetic {endpoint}")).execute(&mut *tx).await?;
    sqlx::query(
        "INSERT INTO public.agent_harnesses(id,agent_id,harness_id,provider_code,lifecycle_status)
        VALUES(gen_random_uuid(),$1,$2,'openai_messages','ready')",
    )
    .bind(peer)
    .bind(endpoint)
    .execute(&mut *tx)
    .await?;
    sqlx::query(
        "UPDATE public.agents SET agent_driver='openai_messages',work_harness_id=$2 WHERE id=$1",
    )
    .bind(peer)
    .bind(endpoint)
    .execute(&mut *tx)
    .await?;
    assert!(
        verify_receipt_with_key(
            &mut tx,
            context,
            get,
            &get_call,
            &internal,
            Some(&encryption)
        )
        .await
        .is_err()
    );
    let Outcome::Completed(external) =
        invoke_with_approval(&mut tx, context, get, &get_call, &encryption).await?
    else {
        panic!()
    };
    assert_eq!(external["harness_id"], endpoint.to_string());
    assert_eq!(external["internal"], false);
    assert!(
        !external.to_string().contains("synthetic-private")
            && !external.to_string().contains("synthetic.invalid")
    );
    verify_receipt_with_key(
        &mut tx,
        context,
        get,
        &get_call,
        &external,
        Some(&encryption),
    )
    .await?;
    let mut renamed = tx.begin().await?;
    sqlx::query("UPDATE public.harnesses SET name=name||' renamed' WHERE id=$1")
        .bind(endpoint)
        .execute(&mut *renamed)
        .await?;
    verify_receipt_with_key(
        &mut renamed, context, get, &get_call, &external, Some(&encryption),
    )
    .await?;
    sqlx::query("UPDATE public.harnesses SET deleted_at=now() WHERE id=$1")
        .bind(endpoint)
        .execute(&mut *renamed)
        .await?;
    assert!(
        verify_receipt_with_key(
            &mut renamed, context, get, &get_call, &external, Some(&encryption),
        )
        .await
        .is_err()
    );
    renamed.rollback().await?;
    // Default policies must park either mutation and bind the answer to
    // the managed agent, the exact driver and the current delegation.
    use crate::{
        app::{
            mcp::native,
            services::authorization_read::{self, Scope},
            orchestration::work::execution::WaitingTool,
        },
        core::user::{Actor, Profile},
    };
    let Context::Work { claim, lease_token } = context else {
        panic!()
    };
    let owner = sqlx::query_scalar::<_, i32>("SELECT user_id FROM public.agents WHERE id=$1")
        .bind(claim.agent_id)
        .fetch_one(&mut *tx)
        .await?;
    let actor = Actor {
        user: Profile {
            id: owner,
            email: "work-approval@example.invalid".into(),
            display_name: None,
            language: None,
            document_open_mode: "default".into(),
            document_library_mode: "default".into(),
            is_active: true,
            invitation_pending: false,
            avatar_url: None,
            created_at: chrono::Utc::now(),
        },
        role_id: Some(role),
        web_session: true,
        session_family: None,
        auth_version: 0,
        api_token_label: None,
        api_token_hash: None,
    };

    let mut probe = tx.begin().await?;
    sqlx::query("INSERT INTO public.role_privileges(role_id,privilege_id) SELECT $1,id FROM public.privileges WHERE code='PERMISSION_DECIDE' ON CONFLICT DO NOTHING").bind(role).execute(&mut *probe).await?;
    sqlx::query(
        "UPDATE public.work SET status='SUCCESS',paused=false,lease_token=NULL WHERE agent_id=$1",
    )
    .bind(peer)
    .execute(&mut *probe)
    .await?;
    for (name, policy, approve) in [
        ("agent_harness_set", EffectPolicy::NonIdempotent, false),
        ("llm_calls", EffectPolicy::NonIdempotent, true),
        ("file_create", EffectPolicy::NonIdempotent, true),
        (
            "service_connection_create",
            EffectPolicy::NonIdempotent,
            true,
        ),
        ("skill_set_enabled",EffectPolicy::NonIdempotent,true),
        ("calendar_create_event", EffectPolicy::NonIdempotent, true),
        ("calendar_action_set", EffectPolicy::NonIdempotent, true),
        ("calendar_update_event", EffectPolicy::NonIdempotent, true),
        ("calendar_delete_event", EffectPolicy::NonIdempotent, true),
        ("agent_create", EffectPolicy::NonIdempotent, true),
        ("agent_title_create", EffectPolicy::NonIdempotent, true),
        ("agent_group_create", EffectPolicy::NonIdempotent, true),
        ("agent_harness_reset", EffectPolicy::Idempotent, true),
    ] {
        let mut call = EffectCall {
            policy,
            ..request(name)
        };
        if !approve {
            call.arguments.insert("harness_id".into(), json!(endpoint));
        }
        if name == "file_create" {
            call.arguments = json!({"name":"Synthetic data","path":"data://","content":"[42]"})
                .as_object()
                .unwrap()
                .clone();
        }
        if name == "llm_calls" {
            call.arguments =
                json!({"date_debut":"2020-01-01T00:00:00Z","date_fin":"2020-01-01T00:00:00Z"})
                    .as_object()
                    .unwrap()
                    .clone();
        }
        let generated;
        let grant=if name.starts_with("calendar_"){
            call.arguments=Box::pin(crate::app::calendar::mcp::tests::change_arguments(&mut probe,claim.agent_id,role,name)).await?;
            generated=catalogue_with_approval(&mut probe,context).await?;
            &generated.iter().find(|def|def.name==name).expect("Calendar action").binding
        }else if name=="skill_set_enabled"{
            sqlx::query("INSERT INTO public.services(code,label,description,connection_schema) VALUES('skills','Skills','','{}') ON CONFLICT(code) DO NOTHING").execute(&mut *probe).await?;
            sqlx::query("INSERT INTO public.connections(agent_id,service_id,active) SELECT $1,id,true FROM public.services WHERE code='skills'").bind(claim.agent_id).execute(&mut *probe).await?;
            sqlx::query("INSERT INTO public.role_privileges(role_id,privilege_id) SELECT $1,id FROM public.privileges WHERE code='SKILL_EDIT' ON CONFLICT DO NOTHING").bind(role).execute(&mut *probe).await?;
            let id:i32=sqlx::query_scalar("INSERT INTO public.skills(code,label,owner_agent_id) VALUES($1,'Guide',$2) RETURNING id").bind(format!("example-{}",Uuid::new_v4().simple())).bind(claim.agent_id).fetch_one(&mut *probe).await?;
            call.arguments=json!({"skill_id":id,"expected_revision":1,"enabled":false}).as_object().unwrap().clone();
            generated=catalogue_with_approval(&mut probe,context).await?;
            &generated.iter().find(|def|def.name==name).expect("Personal Skill control").binding
        }else if name == "service_connection_create" {
            let code = format!("optional_{}", Uuid::new_v4().simple());
            sqlx::query("INSERT INTO public.services(code,label,description,connection_schema) VALUES($1,'Synthetic account','','{}')")
                 .bind(&code).execute(&mut *probe).await?;
            sqlx::query("INSERT INTO public.role_privileges(role_id,privilege_id) SELECT $1,id FROM public.privileges WHERE code='CONNECTION_EDIT' ON CONFLICT DO NOTHING")
                .bind(role).execute(&mut *probe).await?;
            generated = catalogue_with_approval(&mut probe, context).await?;
            let inspect = generated
                .iter()
                .find(|def| def.name == "service_get")
                .unwrap();
            let get = EffectCall {
                tool_name: inspect.name.clone(),
                policy: inspect.policy,
                arguments: json!({"service_code":code}).as_object().unwrap().clone(),
                ..request("service_get")
            };
            let Outcome::Completed(value) =
                invoke_with_approval(&mut probe, context, &inspect.binding, &get, &encryption)
                    .await?
            else {
                panic!("service details")
            };
            let receipt: Value = serde_json::from_str(value.as_str().unwrap())?;
            call.arguments=json!({"service_code":code,"agent_id":claim.agent_id,"expected_version":receipt["version"]}).as_object().unwrap().clone();
            &generated
                .iter()
                .find(|def| def.name == name)
                .expect("service create")
                .binding
        } else if native::is_reference_change(name) {
            assert_eq!(all.iter().any(|d| d.name == name), name == "agent_create");
            sqlx::query("UPDATE public.connection_params SET param_value='all' WHERE connection_id=$1 AND param_name='services.management_scope'").bind(connection).execute(&mut *probe).await?;
            sqlx::query("INSERT INTO public.role_privileges(role_id,privilege_id) SELECT $1,id FROM public.privileges WHERE code IN ('TEAM_EDIT','AGENT_MANAGE_ALL') ON CONFLICT DO NOTHING").bind(role).execute(&mut *probe).await?;
            let config = if name == "agent_create" {
                let title: i32 =
                    sqlx::query_scalar("SELECT title_id FROM public.agents WHERE id=$1")
                        .bind(peer)
                        .fetch_one(&mut *probe)
                        .await?;
                json!({"title_id":title,"user_id":owner,"code":format!("created-{}",Uuid::new_v4().simple()),"first_name":"New","job_description":"<p>Synthetic job</p>"})
            } else if name == "agent_title_create" {
                json!({"label":"Synthetic title","gender":"M"})
            } else {
                json!({"name":"Synthetic group"})
            };
            call.arguments = json!({"configuration":config}).as_object().unwrap().clone();
            generated = catalogue_with_approval(&mut probe, context).await?;
            &generated
                .iter()
                .find(|def| def.name == name)
                .unwrap()
                .binding
        } else {
            binding(name)
        };
        let Outcome::ApprovalRequired(ticket) =
            invoke_with_approval(&mut probe, context, grant, &call, &encryption).await?
        else {
            panic!("missing consent")
        };
        assert!(native::pending(&mut probe, ticket).await?);
        let parked = WaitingTool {
            claim: claim.clone(),
            lease_token: *lease_token,
            inference_id: Uuid::new_v4(),
            request_id: ticket,
            requester: owner,
            binding: grant.clone(),
            call: call.clone(),
            continuation: Value::Null,
        };
        let record = encryption.encrypt(&serde_json::to_string(&parked)?);
        sqlx::query("UPDATE public.work SET attempt_count=1 WHERE id=$1")
            .bind(claim.work_id)
            .execute(&mut *probe)
            .await?;
        sqlx::query("UPDATE public.work_attempts SET data=data||$2 WHERE id=$1")
            .bind(claim.attempt_id)
            .bind(json!({"native_wait":{"request_id":ticket,"record":record}}))
            .execute(&mut *probe)
            .await?;
        let scope = || Scope {
            viewer: owner,
            manage_all: false,
        };
        if !approve {
            let mut changed = probe.begin().await?;
            sqlx::query("UPDATE public.harnesses SET revision=revision+1 WHERE id=$1")
                .bind(endpoint)
                .execute(&mut *changed)
                .await?;
            assert_eq!(
                authorization_read::answer(
                    &mut changed,
                    Some(&encryption),
                    scope(),
                    &actor,
                    ticket,
                    true,
                    false
                )
                .await?,
                None
            );
            changed.rollback().await?;
        }
        assert_eq!(
            sqlx::query_scalar::<_, Uuid>("SELECT work_harness_id FROM public.agents WHERE id=$1")
                .bind(peer)
                .fetch_one(&mut *probe)
                .await?,
            endpoint
        );
        // Exercise the same live permits under a remembered decision, then
        // roll the branch back to retain the one-time and revocation checks.
        let mut remembered = probe.begin().await?;
        assert_eq!(
            authorization_read::answer(
                &mut remembered,
                Some(&encryption),
                scope(),
                &actor,
                ticket,
                approve,
                true,
            )
            .await?,
            Some(true),
            "remembering {name}"
        );
        let replay = native::resume(&mut remembered, context, grant, &call, ticket, &encryption)
            .await
            .unwrap_or_else(|error| panic!("remembered {name}: {error:?}"));
        let value = match replay {
            Outcome::Rejected(value) if !approve => value,
            Outcome::Completed(value) if approve => value,
            _ => panic!("incorrect decision for {name}"),
        };
        native::verify_approved_receipt(
            &mut remembered,
            context,
            grant,
            &call,
            ticket,
            &encryption,
            &value,
        )
        .await
        .unwrap_or_else(|error| panic!("remembered receipt {name}: {error:?}"));
        remembered.rollback().await?;
        assert_eq!(
            authorization_read::answer(
                &mut probe,
                Some(&encryption),
                scope(),
                &actor,
                ticket,
                approve,
                false
            )
            .await?,
            Some(true)
        );
        assert!(!native::pending(&mut probe, ticket).await?);
        let mut forged = call.clone();
        forged.arguments.insert(
            "agent_id".into(),
            json!(if name == "service_connection_create" {
                peer
            } else {
                claim.agent_id
            }),
        );
        assert!(
            native::resume(&mut probe, context, grant, &forged, ticket, &encryption)
                .await
                .is_err()
        );
        let outcome =
            native::resume(&mut probe, context, grant, &call, ticket, &encryption).await?;
        if approve {
            let Outcome::Completed(value) = outcome else {
                panic!("missing authorized change")
            };
            let receipt: Value = serde_json::from_str(value.as_str().unwrap())?;
            if name=="calendar_create_event" {
                assert_eq!(receipt["uid"],"approved-appointment");
                assert_eq!(receipt["revision"],1);
            }else if name=="calendar_update_event" {
                assert_eq!(receipt["state"],"updated");
                assert_eq!(receipt["revision"],2);
            }else if name=="calendar_delete_event" {
                assert_eq!(receipt["state"],"deleted");
                assert_eq!(receipt["revision"],3);
            }else if name=="calendar_action_set" {
                assert_eq!(receipt["instructions"],"Synthetic reminder");
                assert_eq!(receipt["revision"],1);
            }else if name=="skill_set_enabled"{
                assert_eq!(receipt["revision"],2);
                assert_eq!(receipt["owner_agent_id"],claim.agent_id);
                assert_eq!(receipt["kind"],"personal");
                assert!(!sqlx::query_scalar::<_,bool>("SELECT active FROM public.agent_skills WHERE agent_id=$1 AND skill_id=$2").bind(claim.agent_id).bind(receipt["id"].as_i64().unwrap() as i32).fetch_one(&mut *probe).await?);
            }else if name == "service_connection_create" {
                assert_eq!(receipt["connection"]["active"], false);
                assert_eq!(receipt["persisted"], true);
            } else if name == "llm_calls" {
                assert_eq!(receipt, json!([]));
            } else if name == "file_create" {
                assert!(receipt["uri"].as_str().unwrap().starts_with("data://"));
                assert_eq!(receipt["size"], 4);
            } else if native::is_reference_change(name) {
                assert!(receipt["id"].is_number());
            } else {
                assert_eq!(receipt["driver_code"], "internal");
            }
            native::verify_approved_receipt(
                &mut probe,
                context,
                grant,
                &call,
                ticket,
                &encryption,
                &value,
            )
            .await?;
            assert!(
                matches!(native::resume(&mut probe,context,grant,&call,ticket,&encryption).await?, Outcome::Completed(replay) if replay==value)
            );
            if name == "llm_calls" {
                let mut stale = probe.begin().await?;
                sqlx::query("UPDATE public.connections SET active=false WHERE id=$1")
                    .bind(inspector)
                    .execute(&mut *stale)
                    .await?;
                assert!(
                    native::verify_approved_receipt(
                        &mut stale,
                        context,
                        grant,
                        &call,
                        ticket,
                        &encryption,
                        &value
                    )
                    .await
                    .is_err()
                );
                stale.rollback().await?;
            }
            if name == "agent_create" {
                let created = receipt["id"].as_i64().unwrap() as i32;
                assert_eq!(receipt["user_id"], owner);
                assert_eq!(receipt["agent_driver"], "internal");
                assert_eq!(receipt["job_description"], "<p>Synthetic job</p>");
                assert_eq!(sqlx::query_scalar::<_,i64>("SELECT count(*) FROM public.goals g JOIN public.documents d ON d.id=g.tracking_document_id WHERE g.agent_id=$1 AND g.is_weekly_retrospective AND d.deleted_at IS NULL").bind(created).fetch_one(&mut *probe).await?,1);
                assert!(
                    sqlx::query_scalar::<_, bool>(
                        "SELECT EXISTS(SELECT FROM public.connections WHERE agent_id=$1)"
                    )
                    .bind(created)
                    .fetch_one(&mut *probe)
                    .await?
                );
            }
            if native::is_service_change(name) {
                let mut stale = probe.begin().await?;
                sqlx::query("DELETE FROM public.role_privileges WHERE role_id=$1 AND privilege_id IN (SELECT id FROM public.privileges WHERE code=$2)").bind(role).bind(if name.starts_with("calendar_"){"CALENDAR_EDIT"}else if name=="skill_set_enabled"{"SKILL_EDIT"}else{"CONNECTION_EDIT"}).execute(&mut *stale).await?;
                assert!(
                    native::verify_approved_receipt(
                        &mut stale,
                        context,
                        grant,
                        &call,
                        ticket,
                        &encryption,
                        &value
                    )
                    .await
                    .is_err()
                );
                stale.rollback().await?;
            }
            if native::is_reference_change(name) {
                sqlx::query("UPDATE public.connection_params SET param_value='team' WHERE connection_id=$1 AND param_name='services.management_scope'").bind(connection).execute(&mut *probe).await?;
                sqlx::query("DELETE FROM public.role_privileges WHERE role_id=$1 AND privilege_id IN (SELECT id FROM public.privileges WHERE code IN ('TEAM_EDIT','AGENT_MANAGE_ALL'))").bind(role).execute(&mut *probe).await?;
                assert!(
                    native::verify_approved_receipt(
                        &mut probe,
                        context,
                        grant,
                        &call,
                        ticket,
                        &encryption,
                        &value
                    )
                    .await
                    .is_err()
                );
            }
        } else {
            assert!(matches!(outcome, Outcome::Rejected(_)));
        }
    }
    probe.rollback().await?;
    sqlx::query(
        "INSERT INTO public.connection_function_state(connection_id,function_name,enabled,state)
        VALUES($1,'agent_harness_set',true,'enabled'),($1,'agent_harness_reset',true,'enabled')",
    )
    .bind(connection)
    .execute(&mut *tx)
    .await?;
    let tools = catalogue_with_approval(&mut tx, context).await?;
    let select = tools
        .iter()
        .find(|d| d.name == "agent_harness_set")
        .unwrap();
    let reset = tools
        .iter()
        .find(|d| d.name == "agent_harness_reset")
        .unwrap();
    let change = |name: &str, policy| EffectCall {
        policy,
        ..request(name)
    };
    let blocked = change(&reset.name, EffectPolicy::Idempotent);
    assert!(matches!(
        invoke_with_approval(&mut tx, context, &reset.binding, &blocked, &encryption).await?,
        Outcome::Rejected(_)
    ));
    sqlx::query(
        "UPDATE public.work SET status='SUCCESS',paused=false,lease_token=NULL WHERE agent_id=$1",
    )
    .bind(peer)
    .execute(&mut *tx)
    .await?;
    let restore = change(&reset.name, EffectPolicy::Idempotent);
    let Outcome::Completed(restored) =
        invoke_with_approval(&mut tx, context, &reset.binding, &restore, &encryption).await?
    else {
        panic!("reset was refused")
    };
    assert_eq!(restored["operation_status"], "completed");
    assert_eq!(restored["driver_code"], "internal");
    let install = || {
        let mut call = change(&select.name, EffectPolicy::NonIdempotent);
        call.arguments.insert("harness_id".into(), json!(endpoint));
        call
    };
    let wrong_key =
        Encryption::from_master_key(Some("synthetic alternative key for test only"), false)?;
    sqlx::query("UPDATE public.harnesses SET api_token_encrypted=$2 WHERE id=$1")
        .bind(endpoint)
        .bind(wrong_key.encrypt("synthetic-private"))
        .execute(&mut *tx)
        .await?;
    // A broken secret must roll the entire selection back before rejection.
    assert!(matches!(
        invoke_with_approval(&mut tx, context, &select.binding, &install(), &encryption).await?,
        Outcome::Rejected(_)
    ));
    verify_receipt_with_key(
        &mut tx,
        context,
        &reset.binding,
        &restore,
        &restored,
        Some(&encryption),
    )
    .await?;
    sqlx::query("UPDATE public.harnesses SET api_token_encrypted=NULL WHERE id=$1")
        .bind(endpoint)
        .execute(&mut *tx)
        .await?;
    let call = install();
    let Outcome::Completed(selected) =
        invoke_with_approval(&mut tx, context, &select.binding, &call, &encryption).await?
    else {
        panic!("install was refused")
    };
    assert_eq!(selected["harness_id"], endpoint.to_string());
    assert_eq!(selected["operation_status"], "completed");
    assert!(selected.get("base_url").is_none());
    verify_receipt_with_key(
        &mut tx,
        context,
        &select.binding,
        &call,
        &selected,
        Some(&encryption),
    )
    .await?;
    assert!(
        invoke_with_approval(&mut tx, context, &select.binding, &call, &encryption)
            .await
            .is_err()
    );
    assert!(
        verify_receipt_with_key(
            &mut tx,
            context,
            &reset.binding,
            &restore,
            &restored,
            Some(&encryption)
        )
        .await
        .is_err()
    );
    tx.rollback().await?;
    Ok(())
}

// The assembled runtime ships globally enabled packages. The two empty
// catalogue fixtures must start without inherited assignments on every host.
async fn without_inherited_skills(
    tx: &mut Transaction<'_, Postgres>,
    context: &Context,
    agent: i32,
) -> Result<(), Box<dyn std::error::Error>> {
    for inherited in catalogue(tx, context).await? {
        assert!(
            inherited.name.starts_with("skill_") && inherited.name.ends_with("_read_file"),
            "Unexpected native tool before service activation: {}",
            inherited.name
        );
    }
    crate::app::skill::disable_shared_for_test(&mut **tx, agent).await?;
    Ok(())
}
