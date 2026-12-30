use super::*;
#[path = "coexist/prompts.rs"]
mod prompts;

#[tokio::test]
#[ignore = "requires the synchronized disposable Rust integration database"]
async fn postgres_services_coexist_journal_filters_and_revokes_without_reopening() {
    let pool = PgPool::connect(&std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL").unwrap())
        .await
        .unwrap();
    assert_eq!(
        sqlx::query_scalar::<_, String>("SELECT current_database()")
            .fetch_one(&pool)
            .await
            .unwrap(),
        "rust_test"
    );
    let marker = Uuid::new_v4();
    let owner = user(&pool, &format!("review-{marker}")).await;
    let other = user(&pool, &format!("outside-{marker}")).await;
    let revoke = role(&pool, &format!("revoke-{marker}"), &["PERMISSION_REVOKE"]).await;
    let read = role(&pool, &format!("read-{marker}"), &["PERMISSION_ACCESS"]).await;
    sqlx::query(
        "INSERT INTO assignments (user_id,role_id,is_default)
                 VALUES($1,$2,true),($1,$3,false),($4,$2,true)",
    )
    .bind(owner.id)
    .bind(revoke)
    .bind(read)
    .bind(other.id)
    .execute(&pool)
    .await
    .unwrap();
    let agent: i32 = sqlx::query_scalar(
        "WITH title AS (INSERT INTO titles(label,gender) VALUES('Synthetic','N') RETURNING id)
         INSERT INTO agents(user_id,title_id,code,first_name,last_name)
         SELECT $1,id,$2,'Synthetic','Review' FROM title RETURNING id",
    )
    .bind(owner.id)
    .bind(marker.simple().to_string())
    .fetch_one(&pool)
    .await
    .unwrap();
    let permission = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO runtime_action_permissions(id,agent_id,approver_user_id,runtime,
        capability_name,configuration_fingerprint,policy_version)
        VALUES($1,$2,$3,'openai_messages','write_file','old-assignment',1)",
    )
    .bind(permission)
    .bind(agent)
    .bind(owner.id)
    .execute(&pool)
    .await
    .unwrap();
    let ids = [Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4()];
    for (index, id) in ids.iter().enumerate() {
        sqlx::query("INSERT INTO service_action_authorizations(id,operation_key,agent_id,approver_user_id,
            source,capability_kind,capability_name,runtime,context_key,fingerprint,configuration_fingerprint,
            policy_source,mode,status,policy_version,preview,encrypted_arguments,runtime_permission_id)
            VALUES($1,$2,$3,$4,'runtime','tool','write_file','openai_messages','fixture','fixture','fixture',
            'software','ask',$5,1,'target:%_','not-for-the-journal',$6)")
            .bind(id).bind(id.to_string()).bind(agent).bind(owner.id)
            .bind(["pending","approved","completed"][index])
            .bind((index > 0).then_some(permission)).execute(&pool).await.unwrap();
    }
    let master = std::env::var("ENCRYPTION_MASTER_KEY")
        .unwrap_or_else(|_| "synthetic legacy master passphrase 01".into());
    let encryption = Arc::new(Encryption::from_master_key(Some(&master), false).unwrap());
    let key = params::auth_key(&pool, &encryption).await.unwrap();
    let editor = owner.token(revoke, &key);
    let viewer = owner.token(read, &key);
    let outsider = other.token(revoke, &key);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!(
        "http://{}/api/services/action-authorizations",
        listener.local_addr().unwrap()
    );
    // Reproduce only the historical journal endpoints used by these grants.
    let routes = super::super::coexist::routes()
        .merge(crate::app::services::runtime_permissions::routes())
        .merge(crate::app::services::runtime_authorizations::journal_routes())
        .with_state(AppState {
            pool: pool.clone(),
            secure_cookies: false,
            encryption: Some(encryption.clone()),
            shutdown: CancellationToken::new(),
        });
    let server = tokio::spawn(async move { axum::serve(listener, routes).await.unwrap() });
    let transport = provider_transport().unwrap();
    let client = transport.inner().unwrap();
    let list = format!("{base}?agent_id={agent}&q=fichiers&limit=1");
    assert_eq!(get(client, &list, &outsider).await.1["total"], 0);
    let (status, page) = get(client, &list, &viewer).await;
    assert_eq!(status, StatusCode::OK, "{page}");
    assert_eq!(page["total"], 3);
    assert_eq!(page["items"].as_array().unwrap().len(), 1);
    assert!(
        page["items"][0]["title"]
            .as_str()
            .unwrap()
            .contains("fichiers")
    );
    assert!(!page.to_string().contains("not-for-the-journal"));
    let cancel = |token: &str| {
        client
            .post(format!("{base}/{}/cancel", ids[0]))
            .bearer_auth(token)
            .send()
    };
    assert_eq!(
        cancel(&outsider).await.unwrap().status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        cancel(&viewer).await.unwrap().status(),
        StatusCode::FORBIDDEN
    );
    let (one, two) = tokio::join!(cancel(&editor), cancel(&editor));
    let mut statuses = [
        one.unwrap().status().as_u16(),
        two.unwrap().status().as_u16(),
    ];
    statuses.sort();
    assert_eq!(statuses, [200, 409]);
    let policies = format!("{base}/runtime-policies?agent_id={agent}");
    assert_eq!(
        get(client, &policies, &outsider).await.0,
        StatusCode::NOT_FOUND
    );
    let (status, known) = get(client, &policies, &viewer).await;
    assert_eq!(status, StatusCode::OK, "{known}");
    assert_eq!(known[0]["active"], false);
    assert_eq!(known[0]["remembered"], true);
    let permissions = format!("{base}/runtime-permissions");
    let visible = format!("{permissions}?agent_id={agent}");
    assert_eq!(get(client, &visible, &viewer).await.1["total"], 1);
    for (token, status) in [
        (&outsider, 404),
        (&viewer, 403),
        (&editor, 200),
        (&editor, 200),
    ] {
        assert_eq!(
            client
                .delete(format!("{permissions}/{permission}"))
                .bearer_auth(token)
                .send()
                .await
                .unwrap()
                .status()
                .as_u16(),
            status
        );
    }
    assert_eq!(get(client, &visible, &viewer).await.1["total"], 0);
    let update = |token: &str, allowed: Value| {
        client
            .put(format!("{base}/runtime-policies"))
            .bearer_auth(token)
            .json(&json!({"agent_id":agent,"runtime":"openai_messages",
                "capability_name":"write_file","allowed":allowed}))
            .send()
    };
    assert_eq!(
        update(&editor, json!(true)).await.unwrap().status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        update(&outsider, Value::Null).await.unwrap().status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        update(&editor, Value::Null).await.unwrap().status(),
        StatusCode::OK
    );
    let rows: Vec<(String,bool)> = sqlx::query_as(
        "SELECT status,encrypted_arguments IS NULL AND wake_due_at IS NOT NULL
         FROM service_action_authorizations WHERE agent_id=$1 ORDER BY array_position($2::uuid[],id)")
        .bind(agent).bind(&ids[..]).fetch_all(&pool).await.unwrap();
    assert_eq!(
        rows,
        vec![
            ("invalidated".into(), true),
            ("invalidated".into(), true),
            ("completed".into(), false)
        ]
    );
    // Python-issued principal + grant. A second receipt cannot rewrite the outcome.
    let bearer = format!("mcp_{marker}");
    let token_id: i32 = sqlx::query_scalar(
        "INSERT INTO public.agent_mcp_tokens(agent_id,token_encrypted,token_hash,enabled,hidden)
         VALUES($1,$2,$3,true,true) RETURNING id",
    )
    .bind(agent)
    .bind(encryption.encrypt(&bearer))
    .bind(hex::encode(Sha256::digest(bearer.as_bytes())))
    .fetch_one(&pool)
    .await
    .unwrap();
    let endpoint = Uuid::new_v4();
    let assignment = Uuid::new_v4();
    let run = Uuid::new_v4();
    let grant = Uuid::new_v4();
    let context = encryption.encrypt(&format!("runtime-run:{grant}:{}", Uuid::new_v4()));
    sqlx::query("INSERT INTO harnesses(id,name,provider_code,driver_code,enabled,model,base_url)
        VALUES($1,$2,'openai_messages','openai_messages',true,'synthetic','https://synthetic.invalid/v1')")
        .bind(endpoint).bind(format!("Synthetic {endpoint}")).execute(&pool).await.unwrap();
    sqlx::query(
        "INSERT INTO agent_harnesses(id,agent_id,harness_id,provider_code,lifecycle_status)
        VALUES($1,$2,$3,'openai_messages','ready')",
    )
    .bind(assignment)
    .bind(agent)
    .bind(endpoint)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query("UPDATE agents SET agent_driver='openai_messages',work_harness_id=$2 WHERE id=$1")
        .bind(agent)
        .bind(endpoint)
        .execute(&pool)
        .await
        .unwrap();
    let sign =
        |text: &str| hex::encode(encryption.authenticate(b"galaris-action-v1:", text.as_bytes()));
    let context_key = format!("principal:runtime:{run}");
    sqlx::query("INSERT INTO public.runtime_run_grants
        (id,agent_id,token_id,credential_hash,actor_key,context_fingerprint,runtime,context_key,run_key,target_ref,target_revision,expires_at)
        VALUES($1,$2,$3,$4,$5,$6,'openai_messages',$7,$8,$9,'1',now()+interval '10 minutes')")
        .bind(grant).bind(agent).bind(token_id).bind(sign(&json!(context).to_string()))
        .bind(hex::encode(Sha256::digest(context.as_bytes())))
        .bind(sign(r#"{"configuration":{},"context":{}}"#))
        .bind(&context_key).bind(run).bind(format!("harness:{assignment}")).execute(&pool).await.unwrap();
    let request = Uuid::new_v4();
    sqlx::query("INSERT INTO service_action_authorizations(id,operation_key,agent_id,approver_user_id,
            source,capability_kind,capability_name,runtime,context_key,fingerprint,configuration_fingerprint,
            policy_source,mode,status,policy_version,preview,encrypted_arguments,runtime_grant_id,runtime_grant_ref)
            VALUES($1,$2,$3,$4,'runtime','tool','write_file','openai_messages',$5,'fixture','fixture',
            'software','ask','executing',1,'fixture','synthetic',$6,$6::uuid::text)")
            .bind(request).bind(request.to_string()).bind(agent).bind(owner.id)
            .bind(&context_key).bind(grant).execute(&pool).await.unwrap();
    let control = base.replace("action-authorizations", "runtime-authorizations");
    let poll = |path: &str| {
        client
            .get(format!("{control}/{path}"))
            .bearer_auth(&bearer)
            .header("X-Galaris-Run-Context", &context)
    };
    assert_eq!(
        poll("context").send().await.unwrap().status(),
        StatusCode::OK
    );
    assert_eq!(
        poll(&ids[0].to_string()).send().await.unwrap().status(),
        StatusCode::NOT_FOUND
    );
    // Coexistence runtime proposal, review and replay.
    // The human grant can only be used through a web session, the execution
    // grant only through the issuing runtime. Two concurrent claims race.
    let decide = role(&pool, &format!("decide-{marker}"), &["PERMISSION_DECIDE"]).await;
    sqlx::query("INSERT INTO assignments (user_id,role_id,is_default) VALUES($1,$2,false)")
        .bind(owner.id)
        .bind(decide)
        .execute(&pool)
        .await
        .unwrap();
    let decider = owner.token(decide, &key);
    let propose = |callback: &str| {
        client.post(&control).bearer_auth(&bearer).header("X-Galaris-Run-Context",&context)
            .json(&json!({"callback_key":callback,"session":"synthetic","name":"read_file","arguments":{
                "path":"file.txt","nested":{"password":"private-value"},"url":"https://user:pw@example.invalid/item?token=hidden"}})).send()
    };
    let elapsed: Value = propose("elapsed").await.unwrap().json().await.unwrap();
    prompts::expire(&pool, client, &base, &decider, &elapsed).await;
    let proposed = propose("first").await.unwrap();
    assert_eq!(proposed.status(), StatusCode::OK);
    let pending: Value = proposed.json().await.unwrap();
    assert_eq!(pending["status"], "pending");
    let review = format!("{base}/{}", pending["request_id"].as_str().unwrap());
    assert_eq!(
        get(client, &review, &outsider).await.0,
        StatusCode::NOT_FOUND
    );
    let (status, detail) = get(client, &review, &decider).await;
    assert_eq!(status, StatusCode::OK, "{detail}");
    assert_eq!(detail["arguments"]["nested"]["password"], "[redacted]");
    assert_eq!(detail["arguments"]["url"], "https://example.invalid/item");
    assert_eq!(detail["can_remember"], true);
    assert!(!detail.to_string().contains("private-value"));
    let answer = format!("{review}/answer");
    let prompt = prompts::attach(&pool, &pending).await;
    assert_eq!(
        post(client, &answer, &viewer, json!({"approved":true}))
            .await
            .status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        post(
            client,
            &answer,
            &decider,
            json!({"approved":true,"remember":true})
        )
        .await
        .status(),
        StatusCode::OK
    );
    assert_eq!(
        post(client, &answer, &decider, json!({"approved":false}))
            .await
            .status(),
        StatusCode::CONFLICT
    );
    prompts::settled(&pool, prompt).await;
    let (a, b) = tokio::join!(propose("first"), propose("first"));
    let mut claims = 0;
    for response in [a, b] {
        let result: Value = response.unwrap().json().await.unwrap();
        assert_eq!(result["request_id"], pending["request_id"]);
        assert_eq!(result["status"], "executing", "{result}");
        if result["claimed"] == true {
            claims += 1;
        }
    }
    assert_eq!(claims, 1);
    let remembered: Value = propose("next").await.unwrap().json().await.unwrap();
    assert_ne!(remembered["request_id"], pending["request_id"]);
    assert_eq!(remembered["claimed"], true);
    // A runtime receipt is scoped to this grant even when the principal
    // also owns another operation. An uncertain outcome can be finalized
    // once, and subsequent reports cannot replace the terminal receipt.
    let foreign = client
        .post(format!("{control}/receipt"))
        .bearer_auth(&bearer)
        .header("X-Galaris-Run-Context", &context)
        .json(&json!({"request_id":ids[2],"outcome":"failed"}))
        .send().await.unwrap();
    assert_eq!(foreign.status(), StatusCode::NOT_FOUND);
    for outcome in ["outcome_unknown", "completed", "failed"] {
        let response = client
            .post(format!("{control}/receipt"))
            .bearer_auth(&bearer)
            .header("X-Galaris-Run-Context", &context)
            .json(&json!({"request_id":request,"outcome":outcome,"receipt":{"result":outcome}}))
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
    }
    let final_state: Value = poll(&request.to_string())
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(final_state["status"], "completed");
    let saved: String = sqlx::query_scalar(
        "SELECT encrypted_receipt FROM public.service_action_authorizations WHERE id=$1",
    )
    .bind(request)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(encryption.decrypt(&saved).unwrap(), r#"{"result":"completed"}"#);
    let (status, page) = get(client, &visible, &viewer).await;
    assert_eq!(status, StatusCode::OK);
    let remembered = page["items"].as_array().unwrap().iter()
        .find(|row| row["capability_name"] == "read_file").unwrap();
    assert_eq!(remembered["active"], true);
    assert_eq!(remembered["can_revoke"], true);
    let permission = remembered["id"].as_str().unwrap();
    client.delete(format!("{permissions}/{permission}"))
        .bearer_auth(&editor).send().await.unwrap().error_for_status().unwrap();
    let fresh: Value = propose("after-revocation").await.unwrap().json().await.unwrap();
    assert_eq!(fresh["status"], "pending");
    assert_ne!(fresh["claimed"], true);
    sqlx::query("UPDATE runtime_run_grants SET active=false WHERE id=$1")
        .bind(grant)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        poll("context").send().await.unwrap().status(),
        StatusCode::FORBIDDEN
    );
    server.abort();
}
