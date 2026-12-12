use super::*;

#[tokio::test]
#[ignore = "requires the synchronized disposable Rust integration database"]
async fn postgres_work_force_terminate_revokes_a_lease_despite_a_stale_view() {
    let pool = PgPoolOptions::new()
        .max_connections(6)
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
    let (owner, owner_email) = user(&pool, &format!("force-owner-{fixture}"), "en").await;
    let (other, other_email) = user(&pool, &format!("force-other-{fixture}"), "en").await;
    let editor = role(&pool, &format!("force-edit-{fixture}")).await;
    let reader = role(&pool, &format!("force-read-{fixture}")).await;
    sqlx::query(
        "INSERT INTO public.role_privileges (role_id,privilege_id)
         SELECT $1,id FROM public.privileges WHERE code='WORK_EDIT'
         UNION ALL SELECT $2,id FROM public.privileges WHERE code='WORK_ACCESS'",
    )
    .bind(editor)
    .bind(reader)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO public.assignments (user_id,role_id,is_default)
         VALUES($1,$2,true),($1,$3,false),($4,$2,true)",
    )
    .bind(owner)
    .bind(editor)
    .bind(reader)
    .bind(other)
    .execute(&pool)
    .await
    .unwrap();
    let title: i32 = sqlx::query_scalar(
        "INSERT INTO public.titles(label,gender) VALUES('Synthetic','F') RETURNING id",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    let agent: i32 = sqlx::query_scalar(
        "INSERT INTO public.agents(code,user_id,title_id,first_name,last_name)
         VALUES($1,$2,$3,'Synthetic','Operator') RETURNING id",
    )
    .bind(format!("force-{fixture}"))
    .bind(owner)
    .bind(title)
    .fetch_one(&pool)
    .await
    .unwrap();
    let document = Uuid::new_v4();
    sqlx::query("INSERT INTO share_configs (id, resource_kind) VALUES ($1,'document')")
        .bind(document)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO documents
            (id, title, provider_code, resource_id, content_hash, share_id, share_kind, content)
         VALUES($1,'Synthetic tracking','native',$1::uuid::text,'synthetic',$1,'document','<p>Work log</p>')",
    )
    .bind(document)
    .execute(&pool)
    .await
    .unwrap();
    let goal = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO goals (id,agent_id,title,description,tracking_document_id)
         VALUES($1,$2,'Synthetic Goal','<p>Goal supervision</p>',$3)",
    )
    .bind(goal)
    .bind(agent)
    .bind(document)
    .execute(&pool)
    .await
    .unwrap();
    let work_id = Uuid::new_v4();
    let attempt = Uuid::new_v4();
    let prior = Uuid::new_v4();
    let lease = Uuid::new_v4();
    let result = json!({"prompt":"","result":"Already recorded","success":true});
    sqlx::query(
        "INSERT INTO public.work
           (id,agent_id,label,status,revision,paused,ai,cost,lease_token,lease_owner,
            lease_expires_at,attempt_count,next_attempt_at,data,execution_result,goal_id)
         VALUES($1,$2,'Synthetic force termination','EXEC',7,true,true,0.12,$3,
                'synthetic-python-scheduler',now()+interval '5 minutes',2,now(),$4,$5,$6)",
    )
    .bind(work_id)
    .bind(agent)
    .bind(lease)
    .bind(json!({"pause_reasons":["user"],"proof":"durable",
        "retention_reasons":["goal_judgement","audit"]}))
    .bind(&result)
    .bind(goal)
    .execute(&pool)
    .await
    .unwrap();
    let cycle = Uuid::new_v4();
    sqlx::query("INSERT INTO goal_cycles (id,goal_id,work_id,sequence) VALUES ($1,$2,$3,1)")
        .bind(cycle)
        .bind(goal)
        .bind(work_id)
        .execute(&pool)
        .await
        .unwrap();
    let checkpoint = json!({"agent_checkpoint":{"receipt":"durable"}});
    sqlx::query(
        "INSERT INTO public.work_attempts
           (id,work_id,attempt_number,phase,status,worker_id,lease_token,retryable,finished_at,data)
         VALUES($1,$2,1,'DISPATCH','SUCCESS','synthetic-python-scheduler',$3,false,now(),NULL),
               ($4,$2,2,'EXEC','CLAIMED','synthetic-python-scheduler',$5,true,NULL,$6)",
    )
    .bind(prior)
    .bind(work_id)
    .bind(Uuid::new_v4())
    .bind(attempt)
    .bind(lease)
    .bind(&checkpoint)
    .execute(&pool)
    .await
    .unwrap();

    let encryption = Arc::new(
        Encryption::from_master_key(Some("synthetic legacy master passphrase 01"), false).unwrap(),
    );
    let signing_key = params::auth_key(&pool, &encryption).await.unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!(
        "http://{}/api/work/{work_id}/force-terminate",
        listener.local_addr().unwrap()
    );
    let state = AppState {
        pool: pool.clone(),
        secure_cookies: false,
        encryption: Some(encryption),
        shutdown: CancellationToken::new(),
    };
    let server = tokio::spawn(async move {
        axum::serve(listener, routes().with_state(state))
            .await
            .unwrap()
    });
    let transport = provider_transport().unwrap();
    let client = transport.inner().unwrap();
    let stop = |access: &str, revision: i32| {
        client
            .post(&endpoint)
            .bearer_auth(access)
            .header(CONTENT_TYPE, "application/json")
            .body(json!({"expected_revision":revision}).to_string())
            .send()
    };
    let owner_token = token(owner, &owner_email, editor, &signing_key);
    assert_eq!(
        stop(&token(owner, &owner_email, reader, &signing_key), 1)
            .await
            .unwrap()
            .status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        stop(&token(other, &other_email, editor, &signing_key), 1)
            .await
            .unwrap()
            .status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        stop(&owner_token, 0).await.unwrap().status(),
        StatusCode::UNPROCESSABLE_ENTITY
    );
    let cycle_status = || {
        sqlx::query_scalar::<_, String>("SELECT status::text FROM goal_cycles WHERE id=$1")
            .bind(cycle)
            .fetch_one(&pool)
    };
    assert_eq!(cycle_status().await.unwrap(), "RUNNING");

    // In-flight LLM traces may still hold foreign-key key-share locks. The
    // operator must be able to revoke the lease before either trace finishes.
    let mut trace = pool.begin().await.unwrap();
    sqlx::query("SELECT id FROM public.work WHERE id=$1 FOR KEY SHARE")
        .bind(work_id)
        .execute(&mut *trace)
        .await
        .unwrap();
    sqlx::query("SELECT id FROM public.work_attempts WHERE id=$1 FOR KEY SHARE")
        .bind(attempt)
        .execute(&mut *trace)
        .await
        .unwrap();
    // Hold the Goal lock too. The Work stop must persist even if its bounded
    // follow-up cannot access Goal state, then a later command can repair it.
    sqlx::query("SELECT id FROM public.goals WHERE id=$1 FOR UPDATE")
        .bind(goal)
        .execute(&mut *trace)
        .await
        .unwrap();
    let response = tokio::time::timeout(Duration::from_secs(8), stop(&owner_token, 1))
        .await
        .expect("must not wait for the trace")
        .unwrap()
        .error_for_status()
        .unwrap();
    let stopped: Value = serde_json::from_str(&response.text().await.unwrap()).unwrap();
    trace.rollback().await.unwrap();
    assert_eq!(stopped["status"], "ERROR");
    assert_eq!(stopped["paused"], false);
    assert_eq!(
        stopped["data"],
        json!({"proof":"durable","retention_reasons":["goal_judgement","audit"]})
    );
    assert_eq!(stopped["execution_result"]["result"], "Already recorded");
    assert_eq!(cycle_status().await.unwrap(), "RUNNING");

    let response = stop(&owner_token, 1)
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    let repaired: Value = serde_json::from_str(&response.text().await.unwrap()).unwrap();
    assert_eq!(cycle_status().await.unwrap(), "DECIDED");
    assert_eq!(
        repaired["data"],
        json!({"proof":"durable","retention_reasons":["audit"]})
    );
    let response = stop(&owner_token, 1)
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    let repeated: Value = serde_json::from_str(&response.text().await.unwrap()).unwrap();
    assert_eq!(repeated["revision"], repaired["revision"]);
    assert_eq!(repeated["feedback"], stopped["feedback"]);
    let revoked: bool = sqlx::query_scalar(
        "SELECT lease_token IS NULL AND lease_owner IS NULL AND lease_expires_at IS NULL
                AND next_attempt_at IS NULL AND NOT cancel_requested AND cost=0.12
         FROM public.work WHERE id=$1",
    )
    .bind(work_id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert!(revoked);
    let (status, finished, retryable, data): (String, bool, bool, Value) = sqlx::query_as(
        "SELECT status,finished_at IS NOT NULL,retryable,data
         FROM public.work_attempts WHERE id=$1",
    )
    .bind(attempt)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(
        (status.as_str(), finished, retryable),
        ("CANCELLED", true, false)
    );
    assert_eq!(
        data,
        json!({"agent_checkpoint":{"receipt":"durable"},"force_terminated":true})
    );
    let preserved: String =
        sqlx::query_scalar("SELECT status FROM public.work_attempts WHERE id=$1")
            .bind(prior)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(preserved, "SUCCESS");
    // The parent must retain every contribution until both the last delegate
    // and the manual hold are gone. Replaying a stop must never fold twice.
    let parent = Uuid::new_v4();
    let first = Uuid::new_v4();
    let last = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO public.work (id,agent_id,label,status,ai,cost,paused,data)
         VALUES ($1,$2,'Waiting parent','DISPATCH',true,0,true,$3)",
    )
    .bind(parent)
    .bind(agent)
    .bind(json!({"language":"en","pause_reasons":["child","user"],"collab_context":"prior"}))
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO public.work (id,agent_id,label,status,ai,cost,parent_id,data)
         VALUES ($1,$3,'First delegate','DISPATCH',true,0,$4,$5),
                ($2,$3,'Last delegate','DISPATCH',true,0,$4,$5)",
    )
    .bind(first)
    .bind(last)
    .bind(agent)
    .bind(parent)
    .bind(json!({"delegated":true}))
    .execute(&pool)
    .await
    .unwrap();
    let end = |id: Uuid| {
        client
            .post(endpoint.replace(&work_id.to_string(), &id.to_string()))
            .bearer_auth(&owner_token)
            .header(CONTENT_TYPE, "application/json")
            .body(json!({"expected_revision":1}).to_string())
            .send()
    };
    let snapshot = || {
        sqlx::query_as::<_, (bool, Value)>("SELECT paused,data FROM work WHERE id=$1")
            .bind(parent)
            .fetch_one(&pool)
    };
    assert_eq!(end(first).await.unwrap().status(), StatusCode::OK);
    let (held, before) = snapshot().await.unwrap();
    assert!(held);
    assert_eq!(before["collab_context"], "prior");
    assert_eq!(end(last).await.unwrap().status(), StatusCode::OK);
    assert_eq!(snapshot().await.unwrap(), (true, before));
    sqlx::query("UPDATE work SET data=jsonb_set(data,'{pause_reasons}',$2) WHERE id=$1")
        .bind(parent)
        .bind(json!(["child"]))
        .execute(&pool)
        .await
        .unwrap();
    let (a, b) = tokio::join!(end(first), end(last));
    assert_eq!(a.unwrap().status(), StatusCode::OK);
    assert_eq!(b.unwrap().status(), StatusCode::OK);
    let (held, after) = snapshot().await.unwrap();
    assert!(!held);
    assert_eq!(after["collab_rounds"], 1);
    let context = after["collab_context"].as_str().unwrap();
    assert!(context.starts_with("prior"));
    for id in [first, last] {
        assert_eq!(context.matches(&id.to_string()).count(), 1);
    }
    assert_eq!(end(last).await.unwrap().status(), StatusCode::OK);
    assert_eq!(snapshot().await.unwrap(), (false, after));
    // A reply is authoritative only for its journalled recipient in this room.
    let requester: i32 = sqlx::query_scalar(
        "INSERT INTO public.agents(code,user_id,title_id,first_name,last_name)
         VALUES($1,$2,$3,'Synthetic','Requester') RETURNING id",
    )
    .bind(format!("asking-{fixture}"))
    .bind(other)
    .bind(title)
    .fetch_one(&pool)
    .await
    .unwrap();
    let (connection, service): (i32, i32) = sqlx::query_as(
        "INSERT INTO connections(service_id,agent_id,active)
         SELECT id,$1,true FROM services WHERE code='chat' RETURNING id,service_id",
    )
    .bind(agent)
    .fetch_one(&pool)
    .await
    .unwrap();
    let room = Uuid::new_v4();
    let sender = Uuid::new_v4();
    let recipient = Uuid::new_v4();
    let message = Uuid::new_v4();
    let awaiting = Uuid::new_v4();
    let peer = Uuid::new_v4();
    let root = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO messenger_rooms(id,connection_id,external_id,label,kind,conversation_type)
         VALUES($1,$2,$1::uuid::text,'Synthetic','direct','text')",
    )
    .bind(room)
    .bind(connection)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO messenger_users(id,service_id,external_id,agent_id,is_ai)
         VALUES($1,$3,$1::uuid::text,$4,true),($2,$3,$2::uuid::text,$5,true)",
    )
    .bind(sender)
    .bind(recipient)
    .bind(service)
    .bind(requester)
    .bind(agent)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO messenger_messages(id,connection_id,service_id,platform,remote_message_id,
            direction,messenger_room_id,sender_messenger_user_id,status,metadata)
         VALUES($1,$2,$3,'chat',$1::uuid::text,'inbound',$4,$5,'admitted',$6)",
    )
    .bind(message)
    .bind(connection)
    .bind(service)
    .bind(room)
    .bind(sender)
    .bind(json!({"recipient_id":recipient}))
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO work(id,agent_id,label,status,ai,cost,paused,data)
         VALUES($1,$2,'Waiting for reply','DISPATCH',true,0,true,$3)",
    )
    .bind(root)
    .bind(requester)
    .bind(json!({"pause_reasons":["await"]}))
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query("INSERT INTO work(id,agent_id,label,status,ai,cost,paused,parent_id,messenger_connection_id,
            message_group_id,message_platform,data)
         VALUES($1,$2,'Question','DISPATCH',true,0,true,$3,$4,$5,'chat',$6)")
        .bind(awaiting).bind(requester).bind(root).bind(connection).bind(room.to_string())
        .bind(json!({"language":"fr","pause_reasons":["await"],"awaiting_reply":{"peer_user_id":sender,"room_id":room}}))
        .execute(&pool).await.unwrap();
    sqlx::query("INSERT INTO work(id,agent_id,label,status,ai,cost,parent_id,source_work_id,messenger_message_id,data)
         VALUES($1,$2,'Reply','DISPATCH',true,0,$3,$3,$4,$5)")
        .bind(peer).bind(agent).bind(awaiting).bind(message).bind(json!({"resolves_await":awaiting}))
        .execute(&pool).await.unwrap();
    let answer = || {
        sqlx::query_as::<_, (String, bool, Value, Option<String>)>(
            "SELECT status::text,paused,data,feedback FROM work WHERE id=$1",
        )
        .bind(awaiting)
        .fetch_one(&pool)
    };
    assert_eq!(end(peer).await.unwrap().status(), StatusCode::OK);
    assert_eq!(answer().await.unwrap().0, "DISPATCH");
    sqlx::query(
        "UPDATE work SET data=jsonb_set(data,'{awaiting_reply,peer_user_id}',$2) WHERE id=$1",
    )
    .bind(awaiting)
    .bind(json!(recipient))
    .execute(&pool)
    .await
    .unwrap();
    assert_eq!(end(peer).await.unwrap().status(), StatusCode::OK);
    let (status, paused, evidence, feedback) = answer().await.unwrap();
    assert_eq!(status, "ERROR");
    assert!(!paused);
    assert_eq!(evidence["resolved_by_work_id"], json!(peer));
    assert_eq!(evidence["fanned_in"], true);
    assert!(feedback.unwrap().contains("collègue"));
    assert_eq!(end(peer).await.unwrap().status(), StatusCode::OK);
    assert_eq!(answer().await.unwrap().2, evidence);
    // The Work worker can repair a missed callback after restart, but an
    // unsettled error or an active lease must leave the question open.
    let pending = Uuid::new_v4();
    let reply = Uuid::new_v4();
    let inbound = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO messenger_messages(id,connection_id,service_id,platform,remote_message_id,
            direction,messenger_room_id,sender_messenger_user_id,status,metadata)
         VALUES($1,$2,$3,'chat',$1::uuid::text,'inbound',$4,$5,'admitted',$6)",
    )
    .bind(inbound)
    .bind(connection)
    .bind(service)
    .bind(room)
    .bind(sender)
    .bind(json!({"recipient_id":recipient}))
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query("UPDATE work SET paused=true,data=data||$2 WHERE id=$1")
        .bind(root)
        .bind(json!({"pause_reasons":["await"]}))
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO work(id,agent_id,label,status,ai,cost,paused,parent_id,messenger_connection_id,
            message_group_id,message_platform,data)
         VALUES($1,$2,'Next question','DISPATCH',false,0,true,$3,$4,$5,'chat',$6)")
        .bind(pending).bind(requester).bind(root).bind(connection).bind(room.to_string())
        .bind(json!({"pause_reasons":["await"],"awaiting_reply":{"peer_user_id":recipient,"room_id":room}}))
        .execute(&pool).await.unwrap();
    sqlx::query("INSERT INTO work(id,agent_id,label,status,ai,cost,parent_id,source_work_id,
        messenger_message_id,data,lease_token) VALUES($1,$2,'Pending reply','ERROR',true,0,$3,$3,$4,$5,gen_random_uuid())")
        .bind(reply).bind(agent).bind(pending).bind(inbound).bind(json!({"resolves_await":pending}))
        .execute(&pool).await.unwrap();
    let shutdown = CancellationToken::new();
    let worker = tokio::spawn(native_text::serve(pool.clone(), None, shutdown.clone()));
    let projection = || {
        sqlx::query_as::<_, (bool, Value)>("SELECT paused,data FROM work WHERE id=$1")
            .bind(root)
            .fetch_one(&pool)
    };
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(projection().await.unwrap().0);
    sqlx::query(
        "UPDATE work SET status='SUCCESS',lease_token=NULL,feedback='Recovered reply',
        data=data||$2 WHERE id=$1",
    )
    .bind(reply)
    .bind(json!({"objective_blocker":"Missing input"}))
    .execute(&pool)
    .await
    .unwrap();
    let recovered = tokio::time::timeout(Duration::from_secs(12), async {
        loop {
            let (paused, data) = projection().await.unwrap();
            if !paused {
                break data;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    })
    .await
    .expect("a missed peer reply should reach its parent");
    shutdown.cancel();
    worker.await.unwrap();
    assert_eq!(recovered["collab_rounds"], 2);
    let history = recovered["collab_context"].as_str().unwrap();
    assert_eq!(history.matches("Recovered reply").count(), 1);
    assert_eq!(history.matches("Missing input").count(), 1);
    assert!(history.contains("BLOCKED"));
    assert_eq!(history.matches(&awaiting.to_string()).count(), 1);
    server.abort();
}
