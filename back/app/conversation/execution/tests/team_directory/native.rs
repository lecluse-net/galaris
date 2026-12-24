use super::*;
use crate::{
    app::{
        image::generation::fixture::Portrait,
        services::authorization_read::{self, Scope},
    },
    core::user::{self, Actor},
};

const IMAGE: &str = "mcp__galaris__image_generate";
async fn image_provider(
    State((calls, allow)): State<(Arc<AtomicUsize>, bool)>,
    Json(body): Json<Value>,
) -> impl IntoResponse {
    let offered = body["tools"].as_array().expect("Deep SDK catalogue");
    assert!(
        offered
            .iter()
            .any(|d| d["name"] == IMAGE && d["input_schema"]["properties"]["prompt"].is_object())
    );
    for name in [
        "mcp__galaris__team_list",
        "mcp__galaris__skill_galaris_read_file",
        "mcp__galaris__agent_get",
        "mcp__galaris__file_create",
    ] {
        assert!(
            offered.iter().any(|entry| entry["name"] == name),
            "missing {name}"
        );
    }
    let call = calls.fetch_add(1, Ordering::SeqCst);
    if call == 0 {
        directory_sse(
            call,
            json!({"type":"tool_use","id":TOOL_USE,"name":IMAGE,"input":{}}),
            json!({"type":"input_json_delta","partial_json":json!({"prompt":"Appearance, framing and atmosphere: Natural light",
                "destination":"file://","width":1024,"height":1024}).to_string()}),
            "tool_use",
        )
    } else {
        assert_eq!(call, 1);
        let receipt = body["messages"]
            .as_array()
            .unwrap()
            .iter()
            .flat_map(|m| m["content"].as_array().into_iter().flatten())
            .find(|b| b["type"] == "tool_result" && b["tool_use_id"] == TOOL_USE)
            .expect("image receipt");
        assert_eq!(receipt["is_error"] == true, !allow, "{receipt}");
        assert!(
            receipt["content"]
                .to_string()
                .contains(if allow { "file://" } else { "declined" }),
            "{receipt}"
        );
        directory_sse(
            call,
            json!({"type":"text","text":""}),
            json!({"type":"text_delta","text":if allow {"Picture ready."}else{"Declined."}}),
            "end_turn",
        )
    }
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL and bundled Claude CLI"]
async fn postgres_claude_deep_native_image_approval() -> Result<(), Box<dyn std::error::Error>> {
    image_decision(Some(true)).await
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL and bundled Claude CLI"]
async fn postgres_claude_deep_native_image_denial() -> Result<(), Box<dyn std::error::Error>> {
    image_decision(Some(false)).await
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL and bundled Claude CLI"]
async fn postgres_claude_deep_native_image_enabled() -> Result<(), Box<dyn std::error::Error>> {
    image_decision(None).await
}

async fn image_decision(decision: Option<bool>) -> Result<(), Box<dyn std::error::Error>> {
    let allow = decision.unwrap_or(true);
    let pool = test_pool().await;
    let root = Scratch::new();
    let calls = Arc::new(AtomicUsize::new(0));
    let upstream = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let room = Room::create(&pool, &format!("http://{}/v1", upstream.local_addr()?)).await;
    let app = Router::new()
        .route("/v1/messages", post(image_provider))
        .route(
            "/v1/messages/count_tokens",
            post(|| async { Json(json!({"input_tokens":11})) }),
        )
        .with_state((calls.clone(), allow));
    let server = tokio::spawn(async move { axum::serve(upstream, app).await.unwrap() });
    let encryption = Arc::new(Encryption::from_master_key(
        Some("synthetic image permission test key"),
        false,
    )?);
    sqlx::query("UPDATE llm_providers SET catalog_code='anthropic-api',api_key=$2 WHERE id=$1")
        .bind(room.provider_id)
        .bind(encryption.encrypt("synthetic"))
        .execute(&pool)
        .await?;
    let (owner, agent) = (room.requester, room.agent_id);
    let mut tx = pool.begin().await?;
    let role: i32 = sqlx::query_scalar("INSERT INTO roles(code) VALUES($1) RETURNING id")
        .bind(format!("media-{}", Uuid::new_v4()))
        .fetch_one(&mut *tx)
        .await?;
    sqlx::query("INSERT INTO assignments(user_id,role_id,is_default) VALUES($1,$2,true)")
        .bind(owner)
        .bind(role)
        .execute(&mut *tx)
        .await?;
    sqlx::query(
        "INSERT INTO role_privileges(role_id,privilege_id) SELECT $1,id FROM privileges
         WHERE code IN ('FILE_EDIT','PERMISSION_DECIDE','CHAT_SEND','CHAT_ACCESS')",
    )
    .bind(role)
    .execute(&mut *tx)
    .await?;
    sqlx::query(
        "INSERT INTO services(code,label,description,connection_schema)
         VALUES('multimedia','Media','','{}'),('file_sharing','Files','','{}'),('agent','Agent','','{}')
         ON CONFLICT(code) DO NOTHING",
    )
    .execute(&mut *tx)
    .await?;
    sqlx::query(
        "INSERT INTO connections(agent_id,service_id,active)
         SELECT $1,id,true FROM services WHERE code IN ('multimedia','file_sharing','agent')",
    )
    .bind(agent)
    .execute(&mut *tx)
    .await?;
    sqlx::query("INSERT INTO connection_function_state(connection_id,function_name,enabled,state)
        SELECT c.id,'team_list',true,'ask' FROM connections c JOIN services s ON s.id=c.service_id
        WHERE c.agent_id=$1 AND s.code='agent'
        UNION ALL SELECT c.id,'file_create',true,'enabled' FROM connections c JOIN services s ON s.id=c.service_id
        WHERE c.agent_id=$1 AND s.code='file_sharing'")
        .bind(agent).execute(&mut *tx).await?;
    if decision.is_none() {
        sqlx::query(
            "INSERT INTO connection_function_state(connection_id,function_name,enabled,state)
              SELECT c.id,'image_generate',true,'enabled' FROM connections c
              JOIN services s ON s.id=c.service_id WHERE c.agent_id=$1 AND s.code='multimedia'",
        )
        .bind(agent)
        .execute(&mut *tx)
        .await?;
    }
    let actor = Actor {
        user: user::profile(&mut *tx, owner).await.unwrap(),
        role_id: Some(role),
        web_session: true,
        session_family: None,
        auth_version: 0,
        api_token_label: None,
        api_token_hash: None,
    };

    tx.commit().await?;
    let fixture = Portrait::start(&pool, agent, owner, None).await?;
    let cancellation = CancellationToken::new();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:8000")
        .await
        .unwrap();
    let gateway = embedded_anthropic::routes().with_state(AppState {
        pool: pool.clone(),
        secure_cookies: false,
        encryption: Some(encryption.clone()),
        shutdown: CancellationToken::new(),
    });
    let gateway = tokio::spawn(async move {
        axum::serve(
            listener,
            gateway.into_make_service_with_connect_info::<SocketAddr>(),
        )
        .await
        .unwrap();
    });

    let (deep, _) = room.deep(&pool, DeepDriver::ClaudeEmbedded).await;
    enable_directory_budget(&pool, &deep).await;
    let mut request = room.request(deep.origin(), deep.submission_id, "conversation.deep");
    request.deadline_seconds = Some(30.0);
    let store = InferenceStore::new(pool.clone());
    let executor = Arc::new(
        ClaudeExecution::configured(pool.clone(), encryption.clone()).with_test_runtime(
            verified_claude_cli().await,
            root.path().to_owned(),
            "http://127.0.0.1:8000/api/llm/anthropic".parse()?,
        ),
    );
    queue_deep_fixture(&pool, &store, &encryption, deep.clone(), &request).await;
    let worker = tokio::spawn(claude_queue::serve(
        pool.clone(),
        encryption.clone(),
        executor,
        cancellation.clone(),
    ));
    let mut answered = false;
    for _ in 0..300 {
        let state: String = sqlx::query_scalar("SELECT state FROM deep_submissions WHERE id=$1")
            .bind(deep.submission_id)
            .fetch_one(&pool)
            .await?;
        if state != "running" {
            break;
        }
        let mut tx = pool.begin().await?;
        let ids = authorization_read::deep_pending_for_viewer(
            &mut tx,
            Some(&encryption),
            owner,
            agent,
            deep.session_id,
            &[deep.submission_id],
        )
        .await?;
        if let Some(ticket) = ids.get(&deep.submission_id).and_then(|v| v.first()) {
            assert_eq!(fixture.calls(), 0);
            assert!(decision.is_some() && !answered);
            assert!(
                authorization_read::deep_pending_for_viewer(
                    &mut tx,
                    Some(&encryption),
                    owner + 1,
                    agent,
                    deep.session_id,
                    &[deep.submission_id]
                )
                .await?
                .is_empty()
            );
            assert_eq!(
                authorization_read::answer(
                    &mut tx,
                    Some(&encryption),
                    Scope {
                        viewer: owner,
                        manage_all: false
                    },
                    &actor,
                    *ticket,
                    allow,
                    false
                )
                .await?,
                Some(true)
            );
            answered = true;
        }
        tx.commit().await?;
        tokio::time::sleep(Duration::from_millis(80)).await;
    }
    let logical = store.read(deep.lease_token).await?;
    assert_eq!(
        logical.status,
        InferenceState::Completed,
        "model posts = {}, answered = {answered}, generations = {}, {logical:?}",
        calls.load(Ordering::SeqCst),
        fixture.calls()
    );
    assert_eq!(answered, decision.is_some());
    assert_eq!(fixture.calls(), usize::from(allow));
    assert_eq!(calls.load(Ordering::SeqCst), 2);
    cancellation.cancel();
    worker.await?;
    gateway.abort();
    server.abort();
    fixture.cleanup(&pool).await?;
    Ok(())
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL"]
async fn postgres_claude_deep_native_skills_are_agent_scoped()
-> Result<(), Box<dyn std::error::Error>> {
    use crate::app::{
        harness::checkpoint::effects::EffectCall,
        mcp::native::{Context, Outcome, console::work::Grant, invoke},
        skill::runtime,
    };
    let pool = test_pool().await;
    let key = Encryption::from_master_key(Some("synthetic skill fixture master key"), false)?;
    let first = Room::create(&pool, "http://127.0.0.1:1/v1").await;
    let second = Room::create(&pool, "http://127.0.0.1:2/v1").await;
    let (a, _) = first.deep(&pool, DeepDriver::ClaudeEmbedded).await;
    let (b, _) = second.deep(&pool, DeepDriver::ClaudeEmbedded).await;
    enable_directory_budget(&pool, &a).await;
    enable_directory_budget(&pool, &b).await;
    let root = Scratch::new();
    let package = root.path().join("synthetic-guidance");
    std::fs::create_dir_all(&package)?;
    std::fs::write(
        package.join("SKILL.md"),
        "---\nname: synthetic-guidance\ndescription: Read Arcturus guidance\n---\n# Guide\nAgent specific instructions\n",
    )?;
    let mut tx = pool.begin().await?;
    let skill: i32 = sqlx::query_scalar(
        "INSERT INTO skills(code,label) VALUES('synthetic-guidance','Synthetic') RETURNING id",
    )
    .fetch_one(&mut *tx)
    .await?;
    sqlx::query("INSERT INTO agent_skills(agent_id,skill_id,active) VALUES($1,$2,true)")
        .bind(first.agent_id)
        .bind(skill)
        .execute(&mut *tx)
        .await?;
    let ctx = Context::Deep {
        claim: a.clone(),
        requester: first.requester,
        key: Some(key.clone()),
    };
    let other = Context::Deep {
        claim: b,
        requester: second.requester,
        key: Some(key.clone()),
    };
    runtime::with_fixture(root.path().to_owned(), async {
        let (grant, entries) = Grant::resolve(&mut tx, &ctx, &key).await?;
        let def = entries
            .iter()
            .find(|e| e.name == "skill_synthetic_guidance_read_file")
            .expect("assigned package");
        assert!(def.description.contains("Read Arcturus guidance"));
        let call = EffectCall {
            turn_id: a.submission_id,
            operation_id: Uuid::new_v4(),
            tool_call_id: TOOL_USE.into(),
            tool_name: def.name.clone(),
            policy: def.policy,
            arguments: Default::default(),
        };
        let Outcome::Completed(files) = invoke(&mut tx, &ctx, &def.binding, &call).await? else {
            panic!("skill read refused")
        };
        assert!(files.as_str().unwrap().contains("SKILL.md"));
        assert!(
            !Grant::resolve(&mut tx, &other, &key)
                .await?
                .1
                .iter()
                .any(|e| e.name == def.name)
        );
        assert!(grant.recheck(&mut tx, &other, &key).await.is_err());
        assert!(invoke(&mut tx, &other, &def.binding, &call).await.is_err());
        sqlx::query("UPDATE agent_skills SET active=false WHERE agent_id=$1 AND skill_id=$2")
            .bind(first.agent_id)
            .bind(skill)
            .execute(&mut *tx)
            .await?;
        assert!(grant.recheck(&mut tx, &ctx, &key).await.is_err());
        assert!(invoke(&mut tx, &ctx, &def.binding, &call).await.is_err());
        Ok::<(), Box<dyn std::error::Error>>(())
    })
    .await
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL"]
async fn postgres_claude_deep_native_document_receipt_is_submission_bound()
-> Result<(), Box<dyn std::error::Error>> {
    use crate::app::{
        harness::checkpoint::effects::EffectCall,
        mcp::native::{Context, Outcome, console::work::Grant, invoke, verify_receipt},
    };
    let pool = test_pool().await;
    let key = Encryption::from_master_key(Some("synthetic document submission test key"), false)?;
    let room = Room::create(&pool, "http://127.0.0.1:1/v1").await;
    let (a, _) = room.deep(&pool, DeepDriver::ClaudeEmbedded).await;
    enable_directory_budget(&pool, &a).await;
    let mut tx = pool.begin().await?;
    sqlx::query("INSERT INTO services(code,label,description,connection_schema) VALUES('file_sharing','Files','','{}') ON CONFLICT(code) DO NOTHING").execute(&mut *tx).await?;
    let account:i32=sqlx::query_scalar("INSERT INTO connections(agent_id,service_id,active) SELECT $1,id,true FROM services WHERE code='file_sharing' RETURNING id").bind(room.agent_id).fetch_one(&mut *tx).await?;
    sqlx::query("INSERT INTO connection_function_state(connection_id,function_name,enabled,state) VALUES($1,'file_create',true,'enabled')").bind(account).execute(&mut *tx).await?;
    let ctx = Context::Deep {
        claim: a.clone(),
        requester: room.requester,
        key: Some(key.clone()),
    };
    let _registry = crate::app::mcp::native::install_test_documentation(room.agent_id,
        crate::app::documentation::Snapshots::fixture(
            std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("app/mcp/fixtures/documentation"), false));
    let (_, entries) = Grant::resolve(&mut tx, &ctx, &key).await?;
    let list = entries.iter().find(|e| e.name == "file_list").expect("file_list");
    let mut explore = EffectCall {
        turn_id: a.submission_id, operation_id: Uuid::new_v4(), tool_call_id: "discover".into(),
        tool_name: list.name.clone(), policy: list.policy, arguments: Default::default(),
    };
    let Outcome::Completed(root) = invoke(&mut tx, &ctx, &list.binding, &explore).await?
        else { panic!("Deep root discovery failed") };
    assert_eq!(serde_json::from_str::<Value>(root.as_str().unwrap())?["uri"], "galaris://");
    verify_receipt(&mut tx, &ctx, &list.binding, &explore, &root).await?;
    explore.arguments.insert("cursor".into(), json!("1"));
    assert!(matches!(invoke(&mut tx, &ctx, &list.binding, &explore).await?, Outcome::Rejected(_)));
    let def = entries
        .iter()
        .find(|e| e.name == "file_create")
        .expect("file_create");
    let mut call = EffectCall {
        turn_id: a.submission_id,
        operation_id: Uuid::new_v4(),
        tool_call_id: TOOL_USE.into(),
        tool_name: def.name.clone(),
        policy: def.policy,
        arguments: json!({"path":"data://","content":"[0.1,0.2]","name":"Sample"})
            .as_object()
            .unwrap()
            .clone(),
    };
    let Outcome::Completed(value) = invoke(&mut tx, &ctx, &def.binding, &call).await? else {
        panic!("creation failed")
    };
    verify_receipt(&mut tx, &ctx, &def.binding, &call, &value).await?;
    call.operation_id = Uuid::new_v4();
    assert!(
        verify_receipt(&mut tx, &ctx, &def.binding, &call, &value)
            .await
            .is_err()
    );
    Ok(())
}
