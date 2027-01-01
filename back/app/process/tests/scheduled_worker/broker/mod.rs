use super::super::python::can_submit;
use super::*;

#[test]
fn sandbox_stop_does_not_confirm_a_pending_service_effect() {
    let mut job = json!({"stop":"cancelled","broker":{"staged":true}});
    assert!(!unresolved(&job));
    job["broker"]["started"] = json!(true);
    assert!(unresolved(&job));
    finish(&mut job, Ok(json!({"saved":true})));
    assert!(!unresolved(&job));
}

fn graph(operations: Value) -> Value {
    json!({
        "schema_version":"galaris.bpmn/v2","token_semantics":"galaris",
        "nodes":[
            {"id":"start","kind":"start","title":"Start","config":{},"x":1,"y":1},
            {"id":"program","kind":"python","title":"Report","config":{
                "code":"output = {}","capabilities":operations},"x":2,"y":2},
            {"id":"end","kind":"end","title":"End","config":{},"x":3,"y":3}
        ],
        "flows":[{"id":"a","source":"start","target":"program","loop_return":false},
                 {"id":"b","source":"program","target":"end","loop_return":false}]
    })
}

#[test]
fn broker_accepts_distinct_handles_and_never_reissues_an_expired_invocation() {
    let mut capabilities = json!({});
    for i in 0..16 {
        capabilities[format!("alias_{i}")] = json!({"kind":"rest","operation":"a".repeat(155)});
    }
    let plan = Plan::for_requester(&graph(capabilities.clone()), 1, 1).unwrap();
    let node = Uuid::new_v4();
    let file = json!({"uri":"file://synthetic","description":"Example"});
    let bytes =
        python_runner::payload(&plan, "program", &json!({}), &[file.clone()], node).unwrap();
    let envelope: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(envelope["values"]["input_files"][0], file);
    assert_eq!(envelope["handles"].as_object().unwrap().len(), 16);
    assert_ne!(
        envelope["handles"]["alias_0"],
        envelope["handles"]["alias_1"]
    );
    assert_ne!(
        envelope["handles"]["alias_0"],
        json!(python_runner::handle(Uuid::new_v4(), "alias_0"))
    );
    capabilities["extra"] = json!({"kind":"mcp","operation":"team_list"});
    assert!(Plan::for_requester(&graph(capabilities), 1, 1).is_none());
    let mut job = json!({"id":node,"node":"program","submitted":null,"started":1});
    let call = json!({"id":Uuid::new_v4(),"handle":envelope["handles"]["alias_0"],"arguments":{}});
    assert!(register(&mut job, call.clone()));
    assert!(register(&mut job, call.clone()));
    let mut changed = call.clone();
    changed["arguments"]["other"] = json!(true);
    assert!(!register(&mut job, changed));
    let mut second = call.clone();
    second["id"] = json!(Uuid::new_v4());
    assert!(!register(&mut job, second.clone()));
    finish(&mut job, Ok(json!({"value":123})));
    assert!(register(&mut job, second));
    assert!(!register(&mut job, call));
    assert!(can_submit(&job, 999_999));
    job["submitted"] = json!(10);
    assert!(can_submit(&job, 10 + 86_399));
    assert!(!can_submit(&job, 10 + 86_400));
    job["accepted"] = json!(true);
    assert!(!can_submit(&job, 11));
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL"]
async fn postgres_process_runner_rechecks_call_identity_and_service_access()
-> Result<(), Box<dyn std::error::Error>> {
    crate::subscribe_process_events();
    use sqlx::PgPool;
    let pool = PgPool::connect(&std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL")?).await?;
    assert_eq!(
        sqlx::query_scalar::<_, String>("SELECT current_database()")
            .fetch_one(&pool)
            .await?,
        "rust_test"
    );
    let (owner, role, agent, definition) =
        crate::app::process::run_router::tests::operation_fixture(&pool).await;
    let key = Encryption::from_master_key(Some("synthetic process broker test key"), false)?;
    let mut tx = pool.begin().await?;
    let id = Uuid::new_v4();
    let node = Uuid::new_v4();
    let workflow: String =
        sqlx::query_scalar("SELECT engine_process_id FROM process_definitions WHERE id=$1")
            .bind(definition)
            .fetch_one(&mut *tx)
            .await?;
    let connection: i32 = sqlx::query_scalar(
        "INSERT INTO connections(service_id,agent_id,active)
        SELECT id,$1,true FROM services WHERE code='agent' RETURNING id",
    )
    .bind(agent)
    .fetch_one(&mut *tx)
    .await?;
    let graph = graph(
        json!({"team":{"kind":"mcp","operation":"team_list"},"lookup":{"kind":"rest","operation":"synthetic"}}),
    );
    let plan = Plan::for_requester(&graph, agent, owner).unwrap();
    let snapshot = json!({"native_work_requester":owner,"http_role_id":role,"http_dispatch_runtime":"rust",
        "workflow_id":workflow,"definition":{"graph":graph}});
    let mut job = json!({"id":node,"node":"program","accepted":true,"claim":Uuid::new_v4()});
    let call = |alias: &str| json!({"id":Uuid::new_v4(),"handle":python_runner::handle(node,alias),"arguments":{"limit":501}});
    assert!(register(&mut job, call("team")));
    let engine = json!({"native":{"python":job}});
    sqlx::query("INSERT INTO process_runs(id,process_id,launcher_agent_id,requester_user_id,engine_code,correlation_id,
         callback_token,launch_snapshot,status,input,data,engine_metadata) VALUES($1,$2,$3,$4,'galaris',$5,'synthetic',$6,'running','{}','{}',$7)")
        .bind(id).bind(definition).bind(agent).bind(owner).bind(id.to_string()).bind(&snapshot).bind(&engine).execute(&mut *tx).await?;
    sqlx::query("INSERT INTO process_node_runs(id,run_id,node_key,occurrence,admission_order,started_at,context)
        VALUES($1,$2,'program',$3,1,now(),'{}')").bind(node).bind(id).bind(node.to_string()).execute(&mut *tx).await?;
    let run = Run {
        id,
        process_id: definition,
        launcher_agent_id: agent,
        status: "running".into(),
        launch_snapshot: snapshot,
        engine_metadata: engine,
        input: json!({}),
        data: json!({}),
    };
    assert!(
        Box::pin(prepare(&mut tx, &run, &plan, &mut job, Some(&key)))
            .await?
            .is_none()
    );
    assert_eq!(job["broker"]["reply"]["status"], "completed");
    assert_eq!(
        sqlx::query_scalar::<_, String>("SELECT status::text FROM work WHERE id=$1")
            .bind(serde_json::from_value::<Uuid>(
                job["broker"]["work"].clone()
            )?)
            .fetch_one(&mut *tx)
            .await?,
        "SUCCESS"
    );
    // The human decision belongs to this single operation. No model or
    // artificial inference lease is involved in this approval.
    use crate::app::services::authorization_read::{self, Scope};
    let reviewer = crate::core::user::Actor {
        user: crate::core::user::profile(&pool, owner).await.unwrap(),
        role_id: Some(role),
        web_session: true,
        session_family: None,
        auth_version: sqlx::query_scalar("SELECT auth_version FROM users WHERE id=$1")
            .bind(owner)
            .fetch_one(&mut *tx)
            .await?,
        api_token_label: None,
        api_token_hash: None,
    };
    sqlx::query(
        "INSERT INTO role_privileges(role_id,privilege_id)
        SELECT $1,id FROM privileges WHERE code='PERMISSION_DECIDE' ON CONFLICT DO NOTHING",
    )
    .bind(role)
    .execute(&mut *tx)
    .await?;
    sqlx::query(
        "INSERT INTO connection_function_state(connection_id,function_name,enabled,state)
        VALUES($1,'team_list',true,'ask') ON CONFLICT(connection_id,capability_kind,function_name)
        DO UPDATE SET enabled=true,state='ask'",
    )
    .bind(connection)
    .execute(&mut *tx)
    .await?;
    for (allow, revoke) in [(true, false), (false, false), (true, true)] {
        assert!(register(&mut job, call("team")));
        super::super::python::store(&mut tx, id, &job, 0).await?;
        assert!(
            Box::pin(prepare(&mut tx, &run, &plan, &mut job, Some(&key)))
                .await?
                .is_none()
        );
        assert!(
            job["broker"]["reply"].is_null(),
            "expected a pending decision"
        );
        let request: Uuid = serde_json::from_value(job["broker"]["approval"].clone())?;
        let work: Uuid = serde_json::from_value(job["broker"]["work"].clone())?;
        super::super::python::store(&mut tx, id, &job, 0).await?;
        assert!(
            Box::pin(prepare(&mut tx, &run, &plan, &mut job, Some(&key)))
                .await?
                .is_none()
        );
        assert_eq!(job["broker"]["approval"], json!(request));
        assert!(job["broker"]["reply"].is_null());
        let approved = Box::pin(authorization_read::answer(
            &mut tx,
            Some(&key),
            Scope {
                viewer: owner,
                manage_all: false,
            },
            &reviewer,
            request,
            allow,
            false,
        ))
        .await;
        assert!(matches!(approved, Ok(Some(true))), "{approved:?}");
        if revoke {
            sqlx::query("UPDATE connections SET active=false WHERE id=$1")
                .bind(connection)
                .execute(&mut *tx)
                .await?;
        }
        assert!(
            Box::pin(prepare(&mut tx, &run, &plan, &mut job, Some(&key)))
                .await?
                .is_none()
        );
        let expected = allow && !revoke;
        assert_eq!(
            job["broker"]["reply"]["status"],
            if expected { "completed" } else { "rejected" }
        );
        assert_eq!(job["broker"]["reply"]["output"].is_object(), expected);
        let ended: (String, bool) = sqlx::query_as(
            "SELECT w.status::text,a.data ? 'workflow_approval' FROM work w
             JOIN work_attempts a ON a.work_id=w.id WHERE w.id=$1",
        )
        .bind(work)
        .fetch_one(&mut *tx)
        .await?;
        assert_eq!(ended.0, if expected { "SUCCESS" } else { "ERROR" });
        assert!(!ended.1);
    }
    assert!(register(&mut job, call("team")));
    sqlx::query("UPDATE connections SET active=false WHERE id=$1")
        .bind(connection)
        .execute(&mut *tx)
        .await?;
    super::super::python::store(&mut tx, id, &job, 0).await?;
    assert!(
        Box::pin(prepare(&mut tx, &run, &plan, &mut job, Some(&key)))
            .await?
            .is_none()
    );
    assert_eq!(job["broker"]["reply"]["status"], "rejected");
    assert!(register(&mut job, call("not_declared")));
    assert!(capability(&plan, &job).is_none());
    job["broker"]["started"] = json!(true);
    assert!(
        Box::pin(prepare(&mut tx, &run, &plan, &mut job, Some(&key)))
            .await?
            .is_none()
    );
    assert_eq!(job["uncertain"], true);
    assert!(job["broker"]["reply"].is_null());
    tx.rollback().await?;
    Ok(())
}
