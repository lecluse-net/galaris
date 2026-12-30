#[path = "change/discovery.rs"]
mod discovery;
#[path = "change/signal.rs"]
mod signal;
use super::*;
pub(in crate::app::mcp::tests::administration) async fn exercise(
    pool: &PgPool,
    client: &Client,
    url: &str,
    token: &str,
    agent: i32,
    peer: i32,
    role: i32,
    session: &str,
    approvals: &str,
) -> Result<(), sqlx::Error> {
    let call = |name: &str, args: Value, meta: Value| {
        legacy(
            client,
            url,
            token,
            "tools/call",
            json!({"name":name,"arguments":args,"_meta":meta}),
        )
    };
    let account:i32=sqlx::query_scalar("INSERT INTO public.connections(agent_id,service_id,active) SELECT $1,id,true FROM public.services WHERE code='process' RETURNING id").bind(agent).fetch_one(pool).await?;
    sqlx::query("INSERT INTO public.connection_params(connection_id,param_name,param_value) VALUES($1,'services.management_scope','all')").bind(account).execute(pool).await?;
    let workflow = format!("test-{}", Uuid::new_v4());
    let create =
        json!({"workflow_id":workflow,"label":"Workflow","agent_id":peer,"service_code":"n8n"});
    let denied = response(
        call("process_admin_create", create.clone(), json!({})),
        StatusCode::OK,
    )
    .await;
    assert_eq!(denied["result"]["isError"], true);
    assert!(denied["result"]["_meta"]["galaris.authorization/v1"].is_null());
    let inserted=sqlx::query("INSERT INTO public.role_privileges(role_id,privilege_id) SELECT $1,id FROM public.privileges WHERE code='PROCESS_ADMIN' ON CONFLICT DO NOTHING").bind(role).execute(pool).await?.rows_affected();
    Box::pin(discovery::exercise(
        pool, client, url, token, role, session, approvals,
    ))
    .await?;
    let mut process_id = Value::Null;
    let remote = Uuid::new_v4();
    let mut first = None;
    for name in [
        "process_admin_create",
        "process_admin_analyze_run",
        "process_admin_delete_run",
        "process_admin_update",
        "process_admin_delete",
    ] {
        let args = match name {
            "process_admin_create" => create.clone(),
            "process_admin_delete_run" => json!({"run_id":remote}),
            "process_admin_analyze_run" => {
                sqlx::query("INSERT INTO public.process_runs(id,process_id,launcher_agent_id,engine_code,correlation_id,callback_token,status,launch_snapshot,raw_snapshot,error_code)
                    VALUES($1,$2,$3,'n8n',$4,'private-synthetic-callback','error',$5,$6,'engine_unreachable')")
                    .bind(remote).bind(serde_json::from_value::<i32>(process_id.clone()).unwrap()).bind(peer).bind(remote.to_string()).bind(json!({"process_label":"Workflow"})).bind(json!({"private":"synthetic-remote-credentials"})).execute(pool).await?;
                sqlx::query("INSERT INTO public.process_run_events(run_id,source,event_type,payload) VALUES ($1,'engine','activity.failed',$2)")
                    .bind(remote).bind(json!({"error":{"node_name":"Example"}})).execute(pool).await?;
                json!({"run_id":remote})
            }
            "process_admin_update" => {
                json!({"process_id":process_id,"label":"Updated workflow","description":"Example"})
            }
            _ => json!({"process_id":process_id}),
        };
        let request = response(call(name, args.clone(), json!({})), StatusCode::OK).await;
        let meta = &request["result"]["_meta"];
        assert_eq!(
            meta["galaris.authorization/v1"]["status"], "pending",
            "{name} {request}"
        );
        let ticket: Uuid =
            serde_json::from_value(meta["galaris.authorization/v1"]["request_id"].clone()).unwrap();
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
        if name == "process_admin_create" {
            sqlx::query(
                "UPDATE public.connection_params SET param_value='team' WHERE connection_id=$1",
            )
            .bind(account)
            .execute(pool)
            .await?;
            let refused = response(call(name, args.clone(), meta.clone()), StatusCode::OK).await;
            assert_eq!(refused["result"]["isError"], true);
            assert!(!sqlx::query_scalar::<_,bool>("SELECT EXISTS(SELECT FROM public.process_definitions WHERE engine_process_id=$1)").bind(&workflow).fetch_one(pool).await?);
            sqlx::query(
                "UPDATE public.connection_params SET param_value='all' WHERE connection_id=$1",
            )
            .bind(account)
            .execute(pool)
            .await?;
        }
        let done = response(call(name, args.clone(), meta.clone()), StatusCode::OK).await;
        assert_eq!(done["result"]["isError"], false, "{name} {done}");
        let body = &done["result"]["structuredContent"];
        match name {
            "process_admin_analyze_run" => {
                assert_eq!(body["recommendations"].as_array().unwrap().len(), 2);
                assert_eq!(body["failed_steps"], json!(["Example"]));
                assert!(!body.to_string().contains("synthetic-"));
            }
            "process_admin_create" => {
                assert_eq!(body["agent_id"], peer);
                assert_eq!(body["service_code"], "n8n");
                process_id = body["id"].clone();
                first = Some(meta.clone());
            }
            "process_admin_update" => {
                assert_eq!(body["label"], "Updated workflow");
                assert_eq!(body["engine_process_id"], workflow);
                assert_eq!(
                    response(
                        call(
                            "process_admin_create",
                            create.clone(),
                            first.take().unwrap()
                        ),
                        StatusCode::OK
                    )
                    .await["result"]["isError"],
                    true
                );
            }
            _ => assert_eq!(body["deleted"], true),
        }
        assert_eq!(
            response(call(name, args, meta.clone()), StatusCode::OK).await["result"],
            done["result"]
        );
        if name == "process_admin_delete_run" {
            let purged:bool=sqlx::query_scalar("SELECT NOT EXISTS(SELECT FROM public.process_runs WHERE id=$1) AND NOT EXISTS(SELECT FROM public.process_run_events WHERE run_id=$1)").bind(remote).fetch_one(pool).await?;
            assert!(purged);
        }
    }
    let share:Uuid=sqlx::query_scalar("DELETE FROM public.process_definitions WHERE engine_process_id=$1 AND deleted_at IS NOT NULL RETURNING share_id").bind(&workflow).fetch_one(pool).await?;
    sqlx::query("DELETE FROM public.share_configs WHERE id=$1")
        .bind(share)
        .execute(pool)
        .await?;
    let share = Uuid::new_v4();
    let code = format!("share_{share}");
    let id:i32=sqlx::query_scalar("WITH config AS(INSERT INTO public.share_configs(id,resource_kind,global_access) VALUES($1,'process',1) RETURNING id)
        INSERT INTO public.process_definitions(agent_id,service_id,engine_process_id,label,code,bpmn_xml,share_id,share_kind)
        SELECT $3,s.id,$2,'Synthetic',$2,'<fixture/>',config.id,'process' FROM config,public.services s WHERE s.code='galaris' RETURNING id")
        .bind(share).bind(&code).bind(agent).fetch_one(pool).await?;
    sqlx::query("UPDATE public.connection_params SET param_value='usage' WHERE connection_id=$1")
        .bind(account)
        .execute(pool)
        .await?;
    let name = "process_share";
    let args = json!({"process_code":code,"target_agent_id":agent,"access":"read"});
    let refused = response(call(name, args, json!({})), StatusCode::OK).await;
    assert!(refused["result"]["_meta"]["galaris.authorization/v1"].is_null());
    for (index, access) in ["read", "edit", "none"].into_iter().enumerate() {
        let args = json!({"process_code":code,"target_agent_id":peer,"access":access});
        let request = response(call(name, args.clone(), json!({})), StatusCode::OK).await;
        let meta = &request["result"]["_meta"];
        assert_eq!(
            meta["galaris.authorization/v1"]["status"], "pending",
            "{request}"
        );
        let ticket: Uuid =
            serde_json::from_value(meta["galaris.authorization/v1"]["request_id"].clone()).unwrap();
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
        let done = response(call(name, args.clone(), meta.clone()), StatusCode::OK).await;
        assert_eq!(
            done["result"]["structuredContent"]["revoked"],
            access == "none",
            "{done}"
        );
        assert_eq!(
            response(call(name, args, meta.clone()), StatusCode::OK).await["result"],
            done["result"]
        );
        let row:(i32,i32,Option<bool>)=sqlx::query_as("SELECT d.lock_version,c.global_access,g.can_write FROM public.process_definitions d JOIN public.share_configs c ON c.id=d.share_id LEFT JOIN public.share_grants g ON g.share_id=c.id AND g.agent_id=$2 WHERE d.id=$1")
            .bind(id).bind(peer).fetch_one(pool).await?;
        assert_eq!(
            row,
            (
                2 + index as i32,
                1,
                (access != "none").then_some(access == "edit")
            )
        );
    }
    sqlx::query("DELETE FROM public.process_definitions WHERE id=$1")
        .bind(id)
        .execute(pool)
        .await?;
    sqlx::query("DELETE FROM public.share_configs WHERE id=$1")
        .bind(share)
        .execute(pool)
        .await?;
    let graph = json!({"nodes":[{"id":"s","kind":"start","title":"A & B","x":20.0},{"id":"e","kind":"end"}],"flows":[{"id":"link","source":"s","target":"e"}]});
    let mut created = Value::Null;
    let mut original = Value::Null;
    for (index, name) in [
        "process_create",
        "process_update",
        "process_restore",
        "process_archive",
        "process_archive",
    ]
    .into_iter()
    .enumerate()
    {
        let args = match index {
            0 => json!({"title":" Synthetic BPMN ","graph":graph}),
            1 => {
                json!({"process_code":created,"title":"Updated","expected_revision":1,"xml":r#"<definitions xmlns="http://www.omg.org/spec/BPMN/20100524/MODEL" targetNamespace="urn:fixture"><process id="revised" isExecutable="true"><startEvent id="start"/><endEvent id="end"/><sequenceFlow id="link" sourceRef="start" targetRef="end"/></process></definitions>"#})
            }
            2 => json!({"process_code":created,"expected_revision":2,"revision":1}),
            3 => json!({"process_code":created}),
            _ => json!({"process_code":created,"archived":false}),
        };
        let request = response(call(name, args.clone(), json!({})), StatusCode::OK).await;
        let meta = &request["result"]["_meta"];
        assert_eq!(
            meta["galaris.authorization/v1"]["status"], "pending",
            "{name} {request}"
        );
        let ticket: Uuid =
            serde_json::from_value(meta["galaris.authorization/v1"]["request_id"].clone()).unwrap();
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
        let done = response(call(name, args.clone(), meta.clone()), StatusCode::OK).await;
        assert_eq!(done["result"]["isError"], false, "{name} {done}");
        let body = &done["result"]["structuredContent"];
        if index == 0 {
            assert_eq!(body["owner"]["id"], agent);
            assert_eq!(body["graph"]["nodes"][0]["title"], "A & B");
            assert_eq!(body["title"], "Synthetic BPMN");
            original = body["xml"].clone();
            created = body["code"].clone();
            assert!(created.as_str().unwrap().starts_with("proc_"));
        } else {
            assert_eq!(body["code"], created);
            assert_eq!(body["title"], "Updated");
            assert_eq!(body["xml"] == original, index >= 2);
        }
        assert_eq!(body["archived"], index == 3);
        assert_eq!(body["revision"], (index + 1).min(3));
        assert_eq!(
            response(call(name, args, meta.clone()), StatusCode::OK).await["result"],
            done["result"]
        );
    }
    let count:i64=sqlx::query_scalar("SELECT count(*) FROM public.process_definition_revisions v JOIN public.process_definitions d ON d.id=v.process_id WHERE d.code=$1 AND v.author_agent_id=$2").bind(created.as_str().unwrap()).bind(agent).fetch_one(pool).await?;
    assert_eq!(count, 3);
    Box::pin(signal::exercise(pool,client,url,token,agent,&created,session,approvals)).await?;
    for cancel in ["process_run_cancel", "process_admin_cancel_run"] {
        if cancel == "process_admin_cancel_run" {
            sqlx::query(
                "UPDATE public.connection_params SET param_value='all' WHERE connection_id=$1",
            )
            .bind(account)
            .execute(pool)
            .await?;
        }
        let (start, args) = if cancel == "process_run_cancel" {
            (
                "process_start",
                json!({"workflow_id":created,"wait_for_completion":true,"idempotency_key":"calendar-trigger:".repeat(30)}),
            )
        } else {
            (
                "process_admin_start",
                json!({"agent_id":agent,"workflow_id":created,"idempotency_key":Uuid::new_v4()}),
            )
        };
        let request = response(call(start, args.clone(), json!({})), StatusCode::OK).await;
        let meta = &request["result"]["_meta"];
        assert_eq!(
            meta["galaris.authorization/v1"]["status"], "pending",
            "{start} {request}"
        );
        let ticket: Uuid =
            serde_json::from_value(meta["galaris.authorization/v1"]["request_id"].clone()).unwrap();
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
        let done = response(call(start, args.clone(), meta.clone()), StatusCode::OK).await;
        assert_eq!(done["result"]["isError"], false, "{start} {done}");
        let body = &done["result"]["structuredContent"];
        assert_eq!(body["status"], "queued");
        let run: Uuid = serde_json::from_value(body["run_id"].clone()).unwrap();
        assert_eq!(
            response(call(start, args, meta.clone()), StatusCode::OK).await["result"],
            done["result"]
        );
        let mut operations = vec!["process_run_control", cancel];
        if cancel == "process_admin_cancel_run" {
            operations.extend([
                "process_admin_refresh_run",
                "process_admin_analyze_run",
                "process_admin_retry_run",
            ])
        } else {
            operations.extend(["process_analyze_run", "process_run_retry"]);
        }
        for name in operations {
            let args = if name == "process_run_retry" {
                json!({"run_id":run,"idempotency_key":Uuid::new_v4()})
            } else if name != "process_run_control" {
                json!({"run_id":run})
            } else {
                json!({"run_id":run,"action":"pause","expected_revision":0,"command_key":Uuid::new_v4()})
            };
            let request = response(call(name, args.clone(), json!({})), StatusCode::OK).await;
            let meta = &request["result"]["_meta"];
            assert_eq!(
                meta["galaris.authorization/v1"]["status"], "pending",
                "{name} {request}"
            );
            let ticket: Uuid =
                serde_json::from_value(meta["galaris.authorization/v1"]["request_id"].clone())
                    .unwrap();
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
            let done = response(call(name, args.clone(), meta.clone()), StatusCode::OK).await;
            assert_eq!(done["result"]["isError"], false, "{name} {done}");
            let body = &done["result"]["structuredContent"];
            if name.contains("retry") {
                assert_eq!(body["status"], "queued");
                assert_eq!(body["deduplicated"], false);
                assert_ne!(body["run_id"], json!(run));
            } else if name.ends_with("analyze_run") {
                assert_eq!(body["status"], "cancelled");
                assert_eq!(body["success"], false);
                assert_eq!(body["failed_steps"], json!([]));
                let stored: Value =
                    sqlx::query_scalar("SELECT analysis FROM public.process_runs WHERE id=$1")
                        .bind(run)
                        .fetch_one(pool)
                        .await?;
                assert_eq!(&stored, body);
            } else if name == cancel || name == "process_admin_refresh_run" {
                assert_eq!(body["status"], "cancelled")
            } else {
                assert_eq!(body["paused"], true);
                assert_eq!(body["debugger_revision"], 1)
            }
            assert_eq!(
                response(call(name, args, meta.clone()), StatusCode::OK).await["result"],
                done["result"]
            );
            if name.contains("retry") {
                let next = serde_json::from_value::<Uuid>(body["run_id"].clone()).unwrap();
                let events:i64=sqlx::query_scalar("SELECT count(*) FROM public.process_run_events WHERE run_id=$1 AND event_type='run.retried' AND payload->>'new_run_id'=$2").bind(run).bind(next.to_string()).fetch_one(pool).await?;
                assert_eq!(
                    events,
                    if name == "process_admin_retry_run" {
                        1
                    } else {
                        0
                    }
                );
                sqlx::query("DELETE FROM public.process_run_events WHERE run_id=$1")
                    .bind(next)
                    .execute(pool)
                    .await?;
                let jobs = sqlx::query("DELETE FROM public.process_start_jobs WHERE run_id=$1")
                    .bind(next)
                    .execute(pool)
                    .await?
                    .rows_affected();
                assert_eq!(jobs, 1);
                sqlx::query("DELETE FROM public.process_runs WHERE id=$1")
                    .bind(next)
                    .execute(pool)
                    .await?;
            }
        }
        let count:i64=sqlx::query_scalar("SELECT count(*) FROM public.process_run_events WHERE run_id=$1 AND event_type IN ('debugger.pause','run.cancelled')").bind(run).fetch_one(pool).await?;
        assert_eq!(count, 2);
        sqlx::query("DELETE FROM public.process_run_events WHERE run_id=$1")
            .bind(run)
            .execute(pool)
            .await?;
        let job: String = sqlx::query_scalar(
            "DELETE FROM public.process_start_jobs WHERE run_id=$1 RETURNING status",
        )
        .bind(run)
        .fetch_one(pool)
        .await?;
        assert_eq!(job, "cancelled");
        sqlx::query("DELETE FROM public.process_runs WHERE id=$1")
            .bind(run)
            .execute(pool)
            .await?;
    }
    let share: Uuid = sqlx::query_scalar(
        "DELETE FROM public.process_definitions WHERE code=$1 RETURNING share_id",
    )
    .bind(created.as_str().unwrap())
    .fetch_one(pool)
    .await?;
    sqlx::query("DELETE FROM public.share_configs WHERE id=$1")
        .bind(share)
        .execute(pool)
        .await?;
    sqlx::query("DELETE FROM public.service_action_authorizations WHERE connection_id=$1")
        .bind(account)
        .execute(pool)
        .await?;
    sqlx::query("DELETE FROM public.connection_params WHERE connection_id=$1")
        .bind(account)
        .execute(pool)
        .await?;
    sqlx::query("DELETE FROM public.connections WHERE id=$1")
        .bind(account)
        .execute(pool)
        .await?;
    if inserted == 1 {
        sqlx::query("DELETE FROM public.role_privileges WHERE role_id=$1 AND privilege_id IN (SELECT id FROM public.privileges WHERE code='PROCESS_ADMIN')").bind(role).execute(pool).await?;
    }
    Ok(())
}
