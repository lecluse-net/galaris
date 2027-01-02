use super::*;
use crate::{
    app::{
        image::generation::fixture::Portrait,
        services::authorization_read::{self, Scope},
    },
    core::user::{self, Actor},
};

#[path = "native/codex.rs"]
mod codex;
#[path = "native/ssh.rs"]
mod ssh;

#[tokio::test]
#[ignore = "requires disposable PostgreSQL"]
async fn postgres_claude_deep_native_room_reader_keeps_skills_and_services()
-> Result<(), Box<dyn std::error::Error>> {
    use crate::app::conversation::deep_tools::native::DeepTools;
    let pool = test_pool().await;
    let key = Arc::new(Encryption::from_master_key(
        Some("synthetic concurrent Deep catalogue key"),
        false,
    )?);
    let room = Room::create(&pool, "http://127.0.0.1:1/v1").await;
    let (claim, _) = room.deep(&pool, DeepDriver::ClaudeEmbedded).await;
    enable_directory_budget(&pool, &claim).await;
    sqlx::query("INSERT INTO services(code,label,description,connection_schema)
        VALUES('file_sharing','Files','','{}'),('service','Services','','{}') ON CONFLICT(code) DO NOTHING")
        .execute(&pool).await?;
    sqlx::query(
        "INSERT INTO connections(agent_id,service_id,active)
        SELECT $1,id,true FROM services WHERE code IN ('agent','file_sharing','service')",
    )
    .bind(room.agent_id)
    .execute(&pool)
    .await?;

    let _registry = crate::app::conversation::mcp_port::native::install_test_documentation(
        room.agent_id,
        crate::app::documentation::Snapshots::fixture(
            std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                .join("tests/backend/fixtures/documentation"),
            false,
        ),
    );
    // A concurrent Chat history read locks the room while the worker starts.
    let mut reader = pool.begin().await?;
    sqlx::query("SELECT id FROM messenger_rooms WHERE id=$1 FOR SHARE")
        .bind(room.id)
        .fetch_one(&mut *reader)
        .await?;
    let mut tx = pool.begin().await?;
    let open = DeepTools::open(&mut tx, &pool, &key, &claim, CancellationToken::new());
    tokio::pin!(open);
    assert!(
        tokio::time::timeout(Duration::from_millis(250), &mut open)
            .await
            .is_err(),
        "a running reader caused a silent directory-only fallback"
    );
    reader.commit().await?;
    let tools = tokio::time::timeout(Duration::from_secs(5), open)
        .await??
        .expect("full Deep catalogue after the reader commits");
    for name in [
        "team_list",
        "file_list",
        "services_list",
        "skill_galaris_read_file",
    ] {
        assert!(
            tools.entries.iter().any(|entry| entry.name == name),
            "missing {name} in {:?}",
            tools
                .entries
                .iter()
                .map(|d| d.name.as_str())
                .collect::<Vec<_>>()
        );
    }
    Ok(())
}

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
        "mcp__galaris__services_list",
        "mcp__galaris__console_exec",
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
                "destination":"file://","width":"1024","height":1024}).to_string()}),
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
    journey(Scenario::Image(Some(true))).await
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL and bundled Claude CLI"]
async fn postgres_claude_deep_native_image_denial() -> Result<(), Box<dyn std::error::Error>> {
    journey(Scenario::Image(Some(false))).await
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL and bundled Claude CLI"]
async fn postgres_claude_deep_native_image_enabled() -> Result<(), Box<dyn std::error::Error>> {
    journey(Scenario::Image(None)).await
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL and bundled Claude CLI"]
async fn postgres_claude_deep_native_codex_catalogue() -> Result<(), Box<dyn std::error::Error>> {
    let _slot = crate::bridge::openai::codex::FIXTURE_LOCK.lock().await;
    journey(Scenario::Codex).await
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL and bundled Claude CLI"]
async fn postgres_claude_deep_native_codex_rejection() -> Result<(), Box<dyn std::error::Error>> {
    let _slot = crate::bridge::openai::codex::FIXTURE_LOCK.lock().await;
    let pool = test_pool().await;
    let key = Arc::new(Encryption::from_master_key(
        Some("synthetic Deep provider rejection fixture key"),
        false,
    )?);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let address = listener.local_addr()?;
    let room = Room::create(&pool, &format!("http://{address}/v1")).await;
    let _route = codex::configure_model(&pool, &room, &key, address).await?;
    let app = embedded_anthropic::routes()
        .route("/backend-api/codex/responses", post(|| async {
            (axum::http::StatusCode::BAD_REQUEST, Json(json!({"error":{
                "type":"invalid_request_error","code":"invalid_function_parameters",
                "message":"Synthetic private rejection"
            }})))
        }))
        .with_state(AppState {
            pool: pool.clone(),
            secure_cookies: false,
            encryption: Some(key.clone()),
            shutdown: CancellationToken::new(),
        });
    let server = tokio::spawn(async move {
        axum::serve(listener, app.into_make_service_with_connect_info::<SocketAddr>()).await.unwrap();
    });
    let (deep, _) = room.deep(&pool, DeepDriver::ClaudeEmbedded).await;
    let request = room.request(deep.origin(), deep.submission_id, "conversation.deep");
    let store = InferenceStore::new(pool.clone());
    queue_deep_fixture(&pool, &store, &key, deep.clone(), &request).await;
    run_deep_fixture(
        &pool, &key, deep.lease_token, &format!("http://{address}"), CancellationToken::new(),
    ).await;
    server.abort();
    assert_eq!(wait_deep_resolution(&pool, deep.submission_id).await, ("failed".into(), None));
    let failures: Vec<Value> = sqlx::query_scalar(
        "SELECT payload FROM deep_events WHERE submission_id=$1 AND kind='failure'",
    ).bind(deep.submission_id).fetch_all(&pool).await?;
    assert_eq!(failures, [json!({"code":"http","http_status":400})]);
    let receipt: Value = sqlx::query_scalar(
        "SELECT e.payload->'result' FROM llm_call_events e JOIN llm_calls c ON c.id=e.call_id
         WHERE c.deep_submission_id=$1 AND e.payload->>'kind'='result' ORDER BY c.started_at DESC LIMIT 1",
    ).bind(deep.submission_id).fetch_one(&pool).await?;
    assert_eq!(receipt["metadata"]["provider_http_status"], 400);
    assert_eq!(receipt["metadata"]["provider_error_code"], "invalid_function_parameters");
    assert!(!receipt.to_string().contains("Synthetic private rejection"));
    assert_eq!(receipt["usage"]["tool_calls"], 0);

    // Older events did not distinguish a tool schema rejection from other
    // provider failures. Only the owner may consult the matching receipt.
    use crate::app::conversation::deep_control;
    let mut tx = pool.begin().await?;
    sqlx::query("UPDATE deep_events SET payload=$2 WHERE submission_id=$1 AND kind='failure'")
        .bind(deep.submission_id).bind(json!({"code":"provider","http_status":null}))
        .execute(&mut *tx).await?;
    let snapshot = deep_control::room(&mut tx, room.id, room.requester, false, Some(&key)).await?;
    assert_eq!(json!(snapshot)["submissions"][0]["failure"]["code"], "tool_schema");
    for (viewer, expected) in [(Some((room.requester, key.as_ref())), "tool_schema"), (None, "provider")] {
        let rows = deep_control::events(&mut tx, room.id, deep.submission_id, 0, 100, viewer).await?.unwrap();
        let events = json!(rows);
        assert_eq!(events.as_array().unwrap().last().unwrap()["payload"]["code"], expected);
    }
    tx.rollback().await?;
    Ok(())
}

#[derive(Clone, Copy)]
enum Scenario {
    Image(Option<bool>),
    Codex,
    Console(bool),
}

async fn journey(scenario: Scenario) -> Result<(), Box<dyn std::error::Error>> {
    crate::subscribe_agent_events();
    let codex = matches!(scenario, Scenario::Codex);
    let decision = match scenario {
        Scenario::Image(value) => value,
        Scenario::Codex | Scenario::Console(true) => Some(true),
        Scenario::Console(false) => None,
    };
    let allow = decision.unwrap_or(true);
    let pool = test_pool().await;
    let root = Scratch::new();
    let calls = Arc::new(AtomicUsize::new(0));
    let upstream = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let room = Room::create(&pool, &format!("http://{}/v1", upstream.local_addr()?)).await;
    let address = upstream.local_addr()?;
    let app = Router::new()
        .route("/backend-api/codex/responses", post(codex::provider))
        .route("/rpc", post(codex::external))
        .route(
            "/tickets",
            post(|| async { Json(json!({"ticket":"created"})) }),
        )
        .route(
            "/v1/messages",
            match scenario {
                Scenario::Console(_) => post(ssh::provider),
                _ => post(image_provider),
            },
        )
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
    let _route = if codex {
        Some(codex::configure(&pool, &room, &encryption, address).await?)
    } else {
        None
    };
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
         VALUES('multimedia','Media','','{}'),('file_sharing','Files','','{}'),('agent','Agent','','{}'),
                ('service','Services','','{}'),('browser','Browser','','{}')
         ON CONFLICT(code) DO NOTHING",
    )
    .execute(&mut *tx)
    .await?;
    sqlx::query(
        "INSERT INTO connections(agent_id,service_id,active)
         SELECT $1,id,true FROM services WHERE code IN ('multimedia','file_sharing','agent','service','browser')",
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
    if decision.is_none() || codex {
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
    let (account, console, home) = if let Scenario::Console(_) = scenario {
        let (account, home) = crate::app::console::fixture::signed(&pool, &encryption, agent).await;
        (account, None, Some(home))
    } else {
        let fixture =
            crate::app::console::fixture::Fixture::open(&pool, &encryption, agent).await?;
        (fixture.account, Some(fixture), None)
    };
    if !matches!(scenario, Scenario::Console(true)) {
        sqlx::query(
            "INSERT INTO connection_function_state(connection_id,function_name,enabled,state)
              VALUES ($1,'console_exec',true,'enabled'),($1,'console_write',false,'disabled')",
        )
        .bind(account)
        .execute(&pool)
        .await?;
    }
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

    let store = InferenceStore::new(pool.clone());
    let executor = Arc::new(
        ClaudeExecution::configured(pool.clone(), encryption.clone()).with_test_runtime(
            verified_claude_cli().await,
            root.path().to_owned(),
            "http://127.0.0.1:8000/api/llm/anthropic".parse()?,
        ),
    );
    let worker = tokio::spawn(claude_queue::serve(
        pool.clone(),
        encryption.clone(),
        executor,
        cancellation.clone(),
    ));
    let (mut deep, _) = room.deep(&pool, DeepDriver::ClaudeEmbedded).await;
    if codex {
        // First record a real directory-only turn, then enable the other grants
        // without changing the user, room or retained SDK session.
        let directory: i32 = sqlx::query_scalar(
            "SELECT c.id FROM connections c JOIN services s ON s.id=c.service_id
            WHERE c.agent_id=$1 AND s.code='agent'",
        )
        .bind(agent)
        .fetch_one(&pool)
        .await?;
        directory_only(&pool, directory).await;
        let suspended: Vec<i32> = sqlx::query_scalar("UPDATE connections SET active=false
            WHERE agent_id=$1 AND active AND service_id NOT IN (SELECT id FROM services WHERE code IN ('agent','chat'))
            RETURNING id").bind(agent).fetch_all(&pool).await?;
        sqlx::query("UPDATE connection_function_state SET state='enabled' WHERE connection_id=$1 AND function_name='team_list'")
            .bind(directory).execute(&pool).await?;
        enable_directory_budget(&pool, &deep).await;
        let prior = room.request(deep.origin(), deep.submission_id, "conversation.deep");
        queue_deep_fixture(&pool, &store, &encryption, deep.clone(), &prior).await;
        assert_eq!(
            wait_deep_resolution(&pool, deep.submission_id).await,
            ("completed".into(), None)
        );
        assert!(
            sqlx::query_scalar::<_, bool>(
                "SELECT native_history IS NOT NULL FROM deep_sessions WHERE id=$1"
            )
            .bind(deep.session_id)
            .fetch_one(&pool)
            .await?
        );
        sqlx::query("UPDATE connections SET active=true WHERE id=ANY($1)")
            .bind(suspended)
            .execute(&pool)
            .await?;
        sqlx::query("UPDATE agent_skills SET active=true WHERE agent_id=$1")
            .bind(agent)
            .execute(&pool)
            .await?;
        sqlx::query("UPDATE connection_function_state SET state=CASE WHEN function_name='team_list' THEN 'ask' ELSE 'enabled' END,
            enabled=true WHERE connection_id=$1").bind(directory).execute(&pool).await?;
        (deep, _) = room
            .deep_in_session(&pool, DeepDriver::ClaudeEmbedded, deep.session_id)
            .await;
    }
    let attempts = if codex { 7u32 } else { 2u32 };
    deep.request_limit = Some(attempts);
    if matches!(scenario, Scenario::Image(Some(false))) {
        deep.reasoning_effort = Some("high".into());
    }
    sqlx::query(
        "UPDATE deep_submissions SET inference_admission = inference_admission || $2 WHERE id=$1",
    )
    .bind(deep.submission_id)
    .bind(json!({"request_limit":attempts,"tool_call_limit":attempts-1,"tool_calls_used":0,
        "reasoning_effort":deep.reasoning_effort}))
    .execute(&pool)
    .await?;
    let mut request = room.request(deep.origin(), deep.submission_id, "conversation.deep");
    if let Some(effort) = &deep.reasoning_effort {
        request.parameters.additional.insert("reasoning_effort".into(), json!(effort));
    }
    request.deadline_seconds = Some(30.0);
    queue_deep_fixture(&pool, &store, &encryption, deep.clone(), &request).await;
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
    assert_eq!(fixture.calls(), usize::from(allow && home.is_none()));
    if let Some(home) = home {
        let marker = home.join("deep-marker");
        assert_eq!(std::fs::read(&marker)?, b"x");
        std::fs::remove_file(marker)?;
    }
    assert_eq!(
        calls.load(Ordering::SeqCst),
        attempts as usize + usize::from(codex)
    );
    cancellation.cancel();
    worker.await?;
    gateway.abort();
    server.abort();
    fixture.cleanup(&pool).await?;
    if let Some(console) = console {
        console.close(&pool).await?;
    }
    Ok(())
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL"]
async fn postgres_claude_deep_native_skills_are_agent_scoped()
-> Result<(), Box<dyn std::error::Error>> {
    use crate::app::{
        conversation::execution_port::checkpoint::effects::EffectCall,
        conversation::mcp_port::native::{Context, Outcome, console::work::Grant, invoke},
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
        terminal_at: None,
        claim: a.clone(),
        requester: first.requester,
        key: Some(key.clone()),
    };
    let other = Context::Deep {
        terminal_at: None,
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
        conversation::execution_port::checkpoint::effects::EffectCall,
        conversation::mcp_port::native::{Context, Outcome, console::work::Grant, invoke, verify_receipt},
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
        terminal_at: None,
        claim: a.clone(),
        requester: room.requester,
        key: Some(key.clone()),
    };
    let _registry = crate::app::conversation::mcp_port::native::install_test_documentation(
        room.agent_id,
        crate::app::documentation::Snapshots::fixture(
            std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                .join("tests/backend/fixtures/documentation"),
            false,
        ),
    );
    let (_, entries) = Grant::resolve(&mut tx, &ctx, &key).await?;
    let list = entries
        .iter()
        .find(|e| e.name == "file_list")
        .expect("file_list");
    let mut explore = EffectCall {
        turn_id: a.submission_id,
        operation_id: Uuid::new_v4(),
        tool_call_id: "discover".into(),
        tool_name: list.name.clone(),
        policy: list.policy,
        arguments: Default::default(),
    };
    let Outcome::Completed(root) = invoke(&mut tx, &ctx, &list.binding, &explore).await? else {
        panic!("Deep root discovery failed")
    };
    assert_eq!(
        serde_json::from_str::<Value>(root.as_str().unwrap())?["uri"],
        "galaris://"
    );
    verify_receipt(&mut tx, &ctx, &list.binding, &explore, &root).await?;
    explore.arguments.insert("cursor".into(), json!("1"));
    assert!(matches!(
        invoke(&mut tx, &ctx, &list.binding, &explore).await?,
        Outcome::Rejected(_)
    ));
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
