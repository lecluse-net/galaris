use super::*;

#[path = "management_reads/admission.rs"]
mod admission;

#[tokio::test]
#[ignore = "requires the synchronized disposable Rust integration database"]
async fn postgres_work_management_reads_legacy_attempts_with_current_agent_scope() {
    let pool = PgPoolOptions::new()
        .max_connections(4)
        .connect(&std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL").unwrap())
        .await
        .unwrap();
    assert_eq!(
        sqlx::query_scalar::<_, String>("SELECT current_database()")
            .fetch_one(&pool)
            .await
            .unwrap(),
        "rust_test"
    );
    let fixture = Uuid::new_v4();
    let (owner, owner_email) = user(&pool, &format!("historical-owner-{fixture}"), "en").await;
    let (stranger, stranger_email) =
        user(&pool, &format!("historical-other-{fixture}"), "en").await;
    let reader = role(&pool, &format!("historical-read-{fixture}")).await;
    sqlx::query(
        "INSERT INTO public.role_privileges (role_id,privilege_id)
        SELECT $1,id FROM public.privileges WHERE code='WORK_ACCESS'",
    )
    .bind(reader)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query("INSERT INTO public.assignments (user_id,role_id,is_default) VALUES ($1,$3,true),($2,$3,true)")
        .bind(owner).bind(stranger).bind(reader).execute(&pool).await.unwrap();
    let title: i32 = sqlx::query_scalar(
        "INSERT INTO public.titles(label,gender) VALUES('Synthetic','F') RETURNING id",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    let mut agents = Vec::new();
    for (index, user) in [owner, stranger].into_iter().enumerate() {
        let agent: i32 = sqlx::query_scalar(
            "INSERT INTO public.agents(code,user_id,title_id,first_name,last_name,agent_driver)
            VALUES($1,$2,$3,'Synthetic','Historical','internal') RETURNING id",
        )
        .bind(format!("historical-{fixture}-{index}"))
        .bind(user)
        .bind(title)
        .fetch_one(&pool)
        .await
        .unwrap();
        agents.push(agent);
    }
    let parent = Uuid::new_v4();
    let child = Uuid::new_v4();
    let private = Uuid::new_v4();
    for (id, agent, parent_id, status) in [
        (parent, agents[0], None, "SUCCESS"),
        (child, agents[0], Some(parent), "ERROR"),
        (private, agents[1], Some(parent), "EXEC"),
    ] {
        sqlx::query("INSERT INTO public.work (id,agent_id,parent_id,label,objective_media_type,status,ai,cost,data,attempt_count,execution_result)
            VALUES($1,$2,$3,$4,'text/html',$5::workstatus,true,0,$6,1,$7)")
            .bind(id).bind(agent).bind(parent_id).bind(format!("Historic {fixture}" )).bind(status)
            .bind(json!({"objective_blocker":"synthetic missing detail",
                "_agent_run_checkpoint":{"raw":"synthetic checkpoint"},
                "_agent_run_identity":{"request_run_id":id,"lease_token":"synthetic lease"}}))
            .bind(json!({"result":"SyntheticReceipt","messages":[{"tool_arguments":{"api_key":"synthetic-private","query":"preserved"},
                 "tool_result":{"header":"prefix Bearer synthetic-secret suffix"}}]}))
            .execute(&pool).await.unwrap();
        sqlx::query("INSERT INTO public.work_attempts (id,work_id,attempt_number,phase,status,worker_id,lease_token,finished_at)
            VALUES($1,$2,1,'EXEC','SUCCESS','synthetic-python-scheduler',$3,now())")
            .bind(Uuid::new_v4()).bind(id).bind(Uuid::new_v4()).execute(&pool).await.unwrap();
    }
    let encryption = Arc::new(
        Encryption::from_master_key(Some("synthetic legacy master passphrase 01"), false).unwrap(),
    );
    let signing_key = params::auth_key(&pool, &encryption).await.unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}/api/work", listener.local_addr().unwrap());
    let state = AppState {
        pool: pool.clone(),
        secure_cookies: false,
        encryption: Some(encryption),
        shutdown: CancellationToken::new(),
    };
    let server = tokio::spawn(async move {
        axum::serve(listener, routes().with_state(state)).await.unwrap()
    });
    let transport = provider_transport().unwrap();
    let client = transport.inner().unwrap();
    let owner_token = token(owner, &owner_email, reader, &signing_key);
    let stranger_token = token(stranger, &stranger_email, reader, &signing_key);
    let read_path = |path: &str| {
        client
            .get(format!("{base}{path}"))
            .bearer_auth(&owner_token)
    };
    for path in [
        "/active?limit=-1",
        "/active?limit=x",
        "?skip=-1",
        "/recent?active=unknown",
    ] {
        assert_eq!(
            read_path(path).send().await.unwrap().status(),
            StatusCode::UNPROCESSABLE_ENTITY,
            "{path}"
        );
    }
    for path in ["/active", "/active-agents"] {
        let rows: Value = read_path(path).send().await.unwrap().json().await.unwrap();
        assert_eq!(rows, json!([]));
    }
    // Both endpoints must return all 51 authorized rows, including the last
    // requested row even when a foreign Work is part of the selection.
    let active_ids: Vec<Uuid> = sqlx::query_scalar(
        "INSERT INTO public.work (id,agent_id,label,status,paused,ai,cost,data)
         SELECT gen_random_uuid(),$1,'Synthetic activity','EXEC',false,false,0,'{}'::jsonb
         FROM generate_series(1,51) RETURNING id",
    )
    .bind(agents[0])
    .fetch_all(&pool)
    .await
    .unwrap();
    let mut selected = vec![private];
    selected.extend_from_slice(&active_ids);
    for (request, key) in [
        (read_path("/active?limit=51"), "id"),
        (
            client
                .post(format!("{base}/activity"))
                .bearer_auth(&owner_token)
                .json(&json!({"work_ids":selected})),
            "work_id",
        ),
    ] {
        let rows: Vec<Value> = request
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(rows.len(), 51);
        for id in &active_ids {
            assert!(rows.iter().any(|row| row[key] == json!(id)));
        }
    }
    sqlx::query("DELETE FROM public.work WHERE id=ANY($1)")
        .bind(&active_ids)
        .execute(&pool)
        .await
        .unwrap();
    let active_agents: Value = client
        .get(format!("{base}/active-agents"))
        .bearer_auth(&stranger_token)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(active_agents, json!([agents[1]]));
    for path in ["", "/children", "/costs", "/full", "/budget"] {
        assert_eq!(
            read_path(&format!("/{private}{path}"))
                .send()
                .await
                .unwrap()
                .status(),
            StatusCode::NOT_FOUND
        );
    }
    assert_eq!(
        client
            .delete(format!("{base}/{parent}"))
            .bearer_auth(&owner_token)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::FORBIDDEN
    );
    // WORK_ACCESS alone must leave the entire tree intact.
    assert_eq!(
        sqlx::query_scalar::<_, i64>(
            "SELECT count(*) FROM work WHERE id IN ($1,$2) AND deleted_at IS NULL"
        )
        .bind(parent)
        .bind(child)
        .fetch_one(&pool)
        .await
        .unwrap(),
        2
    );
    // Optional Python JSONB fields may contain a JSON null instead of SQL NULL.
    sqlx::query("UPDATE public.work SET data='null'::jsonb WHERE id=$1")
        .bind(child)
        .execute(&pool)
        .await
        .unwrap();
    let filtered: Value = read_path("/recent?errors_only=1&active=false")
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(filtered["total"], 1);
    assert_eq!(filtered["items"][0]["id"], json!(child));
    assert_eq!(filtered["items"][0]["data"], Value::Null);
    for (term, total) in [
        ("syntheticreceipt", 2),
        ("synthetic-private", 0),
        ("checkpoint", 0),
    ] {
        let results: Value = read_path(&format!("/recent?q=Historic%20{term}"))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(results["total"], total);
    }
    let command = |work, operation: &str| {
        client
            .post(format!("{base}/{work}/{operation}"))
            .bearer_auth(&owner_token)
    };
    assert_eq!(
        command(parent, "pause").send().await.unwrap().status(),
        StatusCode::FORBIDDEN
    );
    let get = |path: String| {
        client
            .get(format!("{base}{path}"))
            .bearer_auth(&owner_token)
    };
    let page = get(format!("/recent?q={fixture}&limit=1&errors_only=true"))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    let page: Value = serde_json::from_str(&page.text().await.unwrap()).unwrap();
    assert_eq!(page["total"], 1);
    assert_eq!(
        page["summary"],
        json!({"running":0,"completed":1,"paused":0,"errors":1})
    );
    assert_eq!(page["items"][0]["id"], json!(child));
    let response = get(format!("/{parent}/full"))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    let detail: Value = serde_json::from_str(&response.text().await.unwrap()).unwrap();
    assert_eq!(detail["outcome"], "BLOCKED");
    assert!(detail["data"].get("_agent_run_checkpoint").is_none());
    assert!(
        detail["data"]["_agent_run_identity"]
            .get("lease_token")
            .is_none()
    );
    assert_eq!(
        detail["data"]["_agent_run_identity"]["request_run_id"],
        json!(parent)
    );
    let message = &detail["execution_result"]["messages"][0];
    assert_eq!(
        message["tool_arguments"],
        json!({"api_key":"[REDACTED]","query":"preserved"})
    );
    assert_eq!(
        message["tool_result"]["header"],
        "prefix Bearer [REDACTED] suffix"
    );
    let response = get(format!("/{parent}/children?summary=true"))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    let children: Vec<Value> = serde_json::from_str(&response.text().await.unwrap()).unwrap();
    assert_eq!(children.len(), 1);
    assert_eq!(children[0]["id"], json!(child));
    sqlx::query("UPDATE public.work SET data=coalesce(data,'{}') || $2 WHERE id=$1")
        .bind(parent)
        .bind(json!({"working_set":{"resources":[
            {"resource_type":"artifact","role":"input","reference":"data://legacy"},
            {"resource_type":"artifact","role":"output","reference":"data://prior","state":"superseded"}
        ]}}))
        .execute(&pool).await.unwrap();
    let activity = client
        .post(format!("{base}/activity"))
        .bearer_auth(&owner_token)
        .header(CONTENT_TYPE, "application/json")
        .body(json!({"work_ids":[parent,private]}).to_string())
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    let activity: Vec<Value> = serde_json::from_str(&activity.text().await.unwrap()).unwrap();
    assert_eq!(activity.len(), 1);
    assert_eq!(activity[0]["work_id"], json!(parent));
    assert_eq!(activity[0]["resources"][0], json!({"type":"artifact","reference":"data://legacy",
        "state":"active","label":"","producer_work_id":null}));
    assert_eq!(activity[0]["resources"][1]["state"], "superseded");
    assert_eq!(activity[0]["latest_attempt"]["status"], "SUCCESS");
    assert_eq!(activity[0]["operational"]["operational_state"], "TERMINAL");
    let hold = format!("agent:{}", agents[1]);
    sqlx::query(
        "UPDATE public.work SET paused=true,lease_token=$2,
                 data=data || jsonb_build_object('pause_reasons',$3::jsonb) WHERE id=$1",
    )
    .bind(private)
    .bind(Uuid::new_v4())
    .bind(json!([hold, "await"]))
    .execute(&pool)
    .await
    .unwrap();
    let activity: Vec<Value> = client
        .post(format!("{base}/activity"))
        .bearer_auth(&stranger_token)
        .header(CONTENT_TYPE, "application/json")
        .body(json!({"work_ids":[private]}).to_string())
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(activity[0]["operational"]["operational_state"], "PAUSED");
    assert_eq!(activity[0]["pause_pending"], true);
    let mut db = pool.acquire().await.unwrap();
    let scheduled = crate::app::work::scheduled_status::inspect(&mut db, agents[1], &[private])
        .await
        .unwrap();
    assert_eq!(scheduled[&private].execution_state(), "paused");
    drop(db);
    // A Process reads only the operational state of linked Work, including
    // coordination by a different agent. A deleted child stops contributing.
    let mut tx = pool.begin().await.unwrap();
    sqlx::query(
        "UPDATE public.work SET data=data || '{\"delegated\":true}'::jsonb,
         objective='<p>Awaited result</p>', last_error=repeat('é',1001)||' Bearer hidden-test-secret' WHERE id=$1",
    )
    .bind(private)
    .execute(&mut *tx)
    .await
    .unwrap();
    let states = crate::app::orchestration::work::inspect_workflow_work_items(&mut tx, &[private, parent, parent])
        .await
        .unwrap();
    assert_eq!(states.len(), 2);
    assert_eq!(states[&private]["operational_state"], "PAUSED");
    assert_eq!(
        states[&private]["last_error"],
        format!("{} Bearer [REDACTED]", "é".repeat(1001))
    );
    assert_eq!(states[&parent]["operational_state"], "TERMINAL");
    assert_eq!(states[&parent]["waits"][0]["kind"], "DELEGATED_WORK");
    assert_eq!(states[&parent]["waits"][0]["question"], "Awaited result");
    assert!(!states[&private].to_string().contains("synthetic lease"));
    // A cross-owner child alone is not evidence that the parent delegated it.
    let scope = native_read::Scope { user: owner, global: false };
    let rows = native_read::activity(&mut tx, scope, &[parent, private]).await.unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["operational"]["waits"], json!([]));
    let proof = json!({"parent":parent,"child":private,"caller":agents[0],"target":agents[1],
        "owner":stranger,"objective":"<p>Original request</p>"});
    sqlx::query("UPDATE public.work SET requester_user_id=$1 WHERE id IN ($2,$3)")
        .bind(owner).bind(parent).bind(private).execute(&mut *tx).await.unwrap();
    sqlx::query("UPDATE public.work SET requester_agent_id=$2,source_work_id=parent_id,
        data=data||$3 WHERE id=$1")
        .bind(private).bind(agents[0]).bind(json!({"delegation":proof,
            "awaiting_reply":{"peer_display":"Private participant"}}))
        .execute(&mut *tx).await.unwrap();
    let rows = native_read::activity(&mut tx, scope, &[parent]).await.unwrap();
    assert_eq!(rows[0]["operational"]["waits"], json!([]));
    sqlx::query("UPDATE public.work_attempts SET data=coalesce(data,'{}')||$2 WHERE work_id=$1 AND attempt_number=1")
        .bind(private).bind(json!({"native_delegation":proof})).execute(&mut *tx).await.unwrap();
    let rows = native_read::activity(&mut tx, scope, &[parent, private]).await.unwrap();
    assert_eq!(rows.len(), 1);
    let waits = &rows[0]["operational"]["waits"];
    assert_eq!(waits[0]["kind"], "DELEGATED_WORK");
    assert_eq!(waits[0]["question"], "Original request");
    assert!(!rows[0].to_string().contains("Private participant"));
    assert!(!rows[0].to_string().contains("Awaited result"));
    sqlx::query("UPDATE public.work SET deleted_at=now() WHERE id=$1")
        .bind(private)
        .execute(&mut *tx)
        .await
        .unwrap();
    let states = crate::app::orchestration::work::inspect_workflow_work_items(&mut tx, &[private, parent])
        .await
        .unwrap();
    assert!(!states.contains_key(&private));
    assert_eq!(states[&parent]["waits"], json!([]));
    tx.rollback().await.unwrap();
    let budget = get(format!("/{parent}/budget"))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    let budget: Value = serde_json::from_str(&budget.text().await.unwrap()).unwrap();
    assert_eq!(budget["scope"], "work_tree");
    assert_eq!(budget["provider_hard_cap"], false);
    assert_eq!(
        client
            .get(format!("{base}/{parent}/budget"))
            .bearer_auth(&stranger_token)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::NOT_FOUND
    );
    sqlx::query(
        "UPDATE public.work_attempts SET finished_at=started_at + interval '4 seconds'
                 WHERE work_id IN ($1,$2)",
    )
    .bind(parent)
    .bind(child)
    .execute(&pool)
    .await
    .unwrap();
    let costs = read_path(&format!("/{parent}/costs"))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    let costs: Value = serde_json::from_str(&costs.text().await.unwrap()).unwrap();
    assert_eq!(costs["work_items"], 2);
    assert_eq!(costs["work_items_without_calls"], 2);
    assert_eq!(costs["restricted"], true);
    assert_eq!(costs["duration_seconds"], 8.0);
    assert_eq!(costs["missing_evidence"], true);
    assert_eq!(costs["estimated"], false);
    assert!(costs["summary"]["total_cost"].is_null());
    let call_id = Uuid::new_v4();
    sqlx::query("UPDATE public.work SET data=data || '{\"_startup_timing\":{\"enqueued_at\":\"2026-01-01T00:00:05Z\"}}'::jsonb WHERE id=$1")
        .bind(parent).execute(&pool).await.unwrap();
    sqlx::query("UPDATE public.work_attempts SET data='{\"claimed_at\":\"2026-01-01T00:00:10Z\"}'::jsonb WHERE work_id=$1 AND attempt_number=1")
        .bind(parent).execute(&pool).await.unwrap();
    sqlx::query("INSERT INTO public.llm_calls (id,work_id,purpose,provider_name,requested_model,effective_model,status,
        stream,request_messages,prompt,system_prompt,response_text,reasoning,tool_calls,usage,input_tokens,output_tokens,
        total_tokens,cache_read_tokens,cache_write_tokens,reasoning_tokens,duration,started_at,completed_at,created_at,updated_at,deleted_at,cost,fallback_reason)
        VALUES ($1,$2,'agent.exec','synthetic','test','test','completed',false,'[]','timing-fixture-prompt','','','','[]','{}',1,1,
                2,0,0,0,4,'2026-01-01T00:00:11Z','2026-01-01T00:00:15Z',now(),now(),now(),0.01,
                'MailSubscriptionAccessError: legacy refusal')")
        .bind(call_id).bind(parent).execute(&pool).await.unwrap();
    sqlx::query("INSERT INTO public.llm_call_events (id,call_id,sequence,created_at,payload)
        VALUES ($1,$3,1,'2026-01-01T00:00:12Z','{\"kind\":\"message\",\"message\":{\"type\":\"text\",\"content\":\" \"}}'),
               ($2,$3,2,'2026-01-01T00:00:14Z','{\"kind\":\"message\",\"message\":{\"type\":\"text\",\"content\":\"timing-fixture-content\"}}')")
        .bind(Uuid::new_v4()).bind(Uuid::new_v4()).bind(call_id).execute(&pool).await.unwrap();
    let response = client
        .post(format!("{base}/activity"))
        .bearer_auth(&owner_token)
        .header(CONTENT_TYPE, "application/json")
        .body(json!({"work_ids":[parent,private]}).to_string())
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .text()
        .await
        .unwrap();
    assert!(!response.contains("timing-fixture-"));
    let activity: Vec<Value> = serde_json::from_str(&response).unwrap();
    assert_eq!(activity.len(), 1);
    assert_eq!(activity[0]["mail_profile_routing"], "fallback");
    assert!(!response.to_lowercase().contains("subscription"));
    let timing = &activity[0]["startup_timing"];
    assert_eq!(timing["work_id"], json!(parent));
    assert_eq!(timing["queue_wait_upper_bound_seconds"], json!(5.0));
    assert_eq!(timing["claimed_to_output_seconds"], json!(4.0));
    assert_eq!(
        timing["execution_timing"]["first_output_seconds"],
        json!(3.0)
    );
    assert_eq!(timing["processing_intervals"].as_array().unwrap().len(), 1);
    assert_eq!(timing["processing_intervals"][0]["call_id"], json!(call_id));
    assert_eq!(
        client
            .get(format!("{base}/{parent}/children"))
            .bearer_auth(&stranger_token)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::NOT_FOUND
    );
    let remove = || {
        client
            .delete(format!("{base}/{parent}"))
            .bearer_auth(&owner_token)
    };
    assert_eq!(
        remove().send().await.unwrap().status(),
        StatusCode::FORBIDDEN
    );
    sqlx::query(
        "INSERT INTO public.role_privileges (role_id,privilege_id)
        SELECT $1,id FROM public.privileges WHERE code='WORK_EDIT'",
    )
    .bind(reader)
    .execute(&pool)
    .await
    .unwrap();
    Box::pin(admission::journey(
        &pool,
        client,
        &base,
        &owner_token,
        &agents,
        private,
    ))
    .await;
    let run = Uuid::new_v4();
    sqlx::query("UPDATE public.work SET status='EXEC',lease_token=attempt.lease_token,
                   lease_expires_at=now()+interval '10 minutes',lease_owner='synthetic-python-scheduler',
                   data=$2 FROM public.work_attempts attempt WHERE work.id=$1 AND attempt.work_id=work.id")
        .bind(child)
        .bind(json!({"_agent_run_identity":{"request_run_id":run,"driver_code":"internal",
            "call_recovery":true,"local_interrupt":true}}))
        .execute(&pool).await.unwrap();
    sqlx::query(
        "UPDATE public.work_attempts SET finished_at=NULL,status='CLAIMED',
                   data='{\"agent_checkpoint\":{\"receipt\":\"saved\"}}' WHERE work_id=$1",
    )
    .bind(child)
    .execute(&pool)
    .await
    .unwrap();
    let recovery = json!({"run_id":run,"request_id":Uuid::new_v4(),"expected_control_version":0});
    // The historical worker is gone. A live-looking legacy lease must
    // neither accept recovery requests nor allow a new executor to take over.
    for _ in 0..2 {
        assert_eq!(
            command(child, "recover-call").json(&recovery).send().await.unwrap().status(),
            StatusCode::CONFLICT
        );
    }
    let saved: Value = sqlx::query_scalar("SELECT data FROM public.work_attempts WHERE work_id=$1")
        .bind(child)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(saved["agent_checkpoint"]["receipt"], "saved");
    assert!(saved.get("call_recovery").is_none());
    assert!(saved.get("native_recovery_call").is_none());
    assert_eq!(
        command(private, "pause").send().await.unwrap().status(),
        StatusCode::NOT_FOUND
    );
    for action in ["pause", "run", "resume"] {
        let reply = command(child, action).send().await.unwrap();
        assert_eq!(reply.status(), StatusCode::CONFLICT, "{action}: {}", reply.text().await.unwrap());
    }
    let retained: bool = sqlx::query_scalar(
        "SELECT status='EXEC' AND NOT paused AND lease_owner='synthetic-python-scheduler'
            AND lease_token IS NOT NULL AND attempt_count=1 FROM work WHERE id=$1",
    ).bind(child).fetch_one(&pool).await.unwrap();
    assert!(retained);
    sqlx::query(
        "UPDATE public.work_attempts SET finished_at=now(),status='SUCCESS' WHERE work_id=$1",
    )
    .bind(child)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "UPDATE public.work SET status='EXEC',lease_token=NULL,lease_owner=NULL,
                   lease_expires_at=NULL,cancel_requested=false WHERE id=$1",
    )
    .bind(child)
    .execute(&pool)
    .await
    .unwrap();
    let active = remove().header("accept-language", "en").send().await.unwrap();
    assert_eq!(active.status(), StatusCode::CONFLICT);
    assert!(active.text().await.unwrap().contains("still active"));
    sqlx::query(
        "UPDATE public.work SET status='DISPATCH',paused=true,
         data=data || '{\"input_request\":{\"status\":\"pending\"}}'::jsonb WHERE id=$1",
    )
    .bind(child)
    .execute(&pool)
    .await
    .unwrap();
    let waiting = remove().header("accept-language", "fr").send().await.unwrap();
    assert_eq!(waiting.status(), StatusCode::CONFLICT);
    assert!(waiting.text().await.unwrap().contains("attend une réponse"));
    assert_eq!(
        get(format!("/{parent}")).send().await.unwrap().status(),
        StatusCode::OK
    );
    sqlx::query("UPDATE public.work SET status='ERROR',paused=false,data=data-'input_request' WHERE id=$1")
        .bind(child)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        remove().send().await.unwrap().status(),
        StatusCode::NO_CONTENT
    );
    assert_eq!(
        get(format!("/{parent}")).send().await.unwrap().status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        get(format!("/{child}")).send().await.unwrap().status(),
        StatusCode::NOT_FOUND
    );
    let restore = client.post(format!("{base}/{parent}/restore"));
    assert_eq!(
        restore
            .try_clone()
            .unwrap()
            .bearer_auth(&stranger_token)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        restore
            .bearer_auth(&owner_token)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::OK
    );
    assert_eq!(
        get(format!("/{child}")).send().await.unwrap().status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        client
            .get(format!("{base}/{private}"))
            .bearer_auth(&stranger_token)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::OK
    );
    let attempts: i64 =
        sqlx::query_scalar("SELECT count(*) FROM public.work_attempts WHERE work_id=ANY($1)")
            .bind(&[parent, child, private][..])
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(attempts, 3);

    let cleanup = || {
        client
            .delete(format!("{base}/cleanup"))
            .bearer_auth(&owner_token)
    };
    assert_eq!(
        cleanup().send().await.unwrap().status(),
        StatusCode::FORBIDDEN
    );
    sqlx::query(
        "INSERT INTO public.role_privileges (role_id,privilege_id)
        SELECT $1,id FROM public.privileges WHERE code='WORK_PURGE'",
    )
    .bind(reader)
    .execute(&pool)
    .await
    .unwrap();
    let archived = Uuid::new_v4();
    let predecessor = Uuid::new_v4();
    let retained = Uuid::new_v4();
    let foreign = Uuid::new_v4();
    for (id, agent, data) in [
        (archived, agents[0], json!({})),
        (predecessor, agents[0], json!({})),
        (
            retained,
            agents[0],
            json!({"retention_reasons":["goal_judgement"]}),
        ),
        (foreign, agents[1], json!({})),
    ] {
        sqlx::query(
            "INSERT INTO public.work (id,agent_id,label,status,data,deleted_at,ai,cost)
             VALUES($1,$2,'Synthetic archive','SUCCESS',$3,now(),false,0)",
        )
        .bind(id)
        .bind(agent)
        .bind(data)
        .execute(&pool)
        .await
        .unwrap();
    }
    sqlx::query("UPDATE public.work SET source_work_id=$2 WHERE id=$1")
        .bind(retained)
        .bind(predecessor)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        cleanup().send().await.unwrap().status(),
        StatusCode::NO_CONTENT
    );
    let mut remaining: Vec<Uuid> =
        sqlx::query_scalar("SELECT id FROM public.work WHERE id=ANY($1)")
            .bind(
                &[
                    parent,
                    child,
                    private,
                    archived,
                    predecessor,
                    retained,
                    foreign,
                ][..],
            )
            .fetch_all(&pool)
            .await
            .unwrap();
    remaining.sort();
    let mut preserved = vec![parent, child, private, predecessor, retained, foreign];
    preserved.sort();
    assert_eq!(
        remaining, preserved,
        "purge must retain active lineage and respect ownership"
    );
    server.abort();
    sqlx::query("DELETE FROM public.llm_calls WHERE id=$1")
        .bind(call_id)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("DELETE FROM public.work WHERE id=ANY($1)")
        .bind(
            &[
                parent,
                child,
                private,
                archived,
                predecessor,
                retained,
                foreign,
            ][..],
        )
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("DELETE FROM public.agents WHERE id=ANY($1)")
        .bind(&agents)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("DELETE FROM public.assignments WHERE role_id=$1")
        .bind(reader)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("DELETE FROM public.role_privileges WHERE role_id=$1")
        .bind(reader)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("DELETE FROM public.roles WHERE id=$1")
        .bind(reader)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("DELETE FROM public.users WHERE id=ANY($1)")
        .bind(&[owner, stranger][..])
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("DELETE FROM public.titles WHERE id=$1")
        .bind(title)
        .execute(&pool)
        .await
        .unwrap();
}
