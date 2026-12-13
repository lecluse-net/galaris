use super::*;
use crate::app::chat::message_router;

const PRIOR_CALL: &str = "toolu_synthetic_previous_directory_read";
const PRIOR_PROMPT: &str = "Cherche une équipe synthétique.";
const PRIOR_ANSWER: &str = "Équipe synthétique trouvée.";

struct PreviousTurn {
    asked: DirectoryRead,
    team: i32,
    search: String,
    requests: Mutex<Vec<Value>>,
}

impl PreviousTurn {
    fn arguments(&self, read: DirectoryRead) -> Value {
        match read {
            DirectoryRead::List => json!({"search":self.search,"limit":1}),
            DirectoryRead::Members => json!({"team_id":self.team,"kind":"user","limit":1}),
            DirectoryRead::Agents => unreachable!("this fixture only tests Team approvals"),
        }
    }
}

async fn provider(
    State(probe): State<Arc<PreviousTurn>>,
    Json(request): Json<Value>,
) -> impl IntoResponse {
    let index = {
        let mut requests = probe.requests.lock().unwrap();
        requests.push(request);
        requests.len() - 1
    };
    let call = match index {
        0 => Some((
            PRIOR_CALL,
            DirectoryRead::List,
            probe.arguments(DirectoryRead::List),
        )),
        2 => Some((TOOL_USE, probe.asked, probe.arguments(probe.asked))),
        _ => None,
    };
    provider_answer(index, call, if index == 1 { PRIOR_ANSWER } else { ANSWER })
}

#[tokio::test]
#[ignore = "requires synchronized disposable PostgreSQL and the pinned Claude Agent executable"]
async fn postgres_agent_official_claude_deep_asks_after_a_retained_list_turn() {
    let pool = test_pool().await;
    let binary = PathBuf::from(
        std::env::var_os("GALARIS_TEST_CLAUDE_CLI").expect("set the bundled CLI path"),
    );
    let version = tokio::process::Command::new(&binary)
        .arg("--version")
        .output()
        .await
        .unwrap();
    assert!(version.status.success());
    assert_eq!(
        String::from_utf8_lossy(&version.stdout)
            .split_whitespace()
            .next(),
        Some("2.1.328")
    );
    let master = std::env::var("ENCRYPTION_MASTER_KEY")
        .unwrap_or_else(|_| "synthetic legacy master passphrase 01".into());
    let encryption = Arc::new(Encryption::from_master_key(Some(&master), false).unwrap());
    let transport = provider_transport().unwrap();
    let client = transport.inner().unwrap();
    for read in [DirectoryRead::Members, DirectoryRead::List] {
        // Members covers a still-valid previous List tape. List also exercises
        // withdrawing Enabled while mounting the Ask capability for itself.
        qualify(&pool, &encryption, &binary, client, read).await;
    }
}

async fn qualify(
    pool: &PgPool,
    encryption: &Arc<Encryption>,
    binary: &Path,
    client: &Client,
    asked: DirectoryRead,
) {
    let root = Scratch::new();
    let search = Uuid::new_v4().simple().to_string();
    let team: i32 =
        sqlx::query_scalar("INSERT INTO public.agent_groups(name) VALUES($1) RETURNING id")
            .bind(format!("Équipe synthétique {search}"))
            .fetch_one(pool)
            .await
            .unwrap();
    if asked == DirectoryRead::Members {
        seed_members(pool, team, &search).await;
    }
    let probe = Arc::new(PreviousTurn {
        asked,
        team,
        search,
        requests: Mutex::new(Vec::new()),
    });
    let upstream_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let upstream_url = format!("http://{}/v1", upstream_listener.local_addr().unwrap());
    let upstream = Router::new()
        .route("/v1/messages", post(provider))
        .route(
            "/v1/messages/count_tokens",
            post(|| async { Json(json!({"input_tokens":11})) }),
        )
        .with_state(probe.clone());
    let upstream =
        tokio::spawn(async move { axum::serve(upstream_listener, upstream).await.unwrap() });
    let room = Room::create(pool, &upstream_url).await;
    sqlx::query("UPDATE llm_providers SET catalog_code='anthropic-api',api_key=$2 WHERE id=$1")
        .bind(room.provider_id)
        .bind(encryption.encrypt("synthetic-retained-list-token"))
        .execute(pool)
        .await
        .unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let web = format!("http://{}", listener.local_addr().unwrap());
    let cancellation = CancellationToken::new();
    let app = embedded_anthropic::routes()
        .merge(message_router::routes())
        .merge(authorization_read_router::routes())
        .merge(crate::core::user::routes())
        .with_state(AppState {
            pool: pool.clone(),
            secure_cookies: false,
            encryption: Some(encryption.clone()),
            shutdown: cancellation.clone(),
        });
    let server = tokio::spawn(async move {
        axum::serve(
            listener,
            app.into_make_service_with_connect_info::<SocketAddr>(),
        )
        .await
        .unwrap();
    });
    let executor = Arc::new(
        ClaudeExecution::configured(pool.clone(), encryption.clone()).with_test_runtime(
            binary.to_owned(),
            root.path().to_owned(),
            Url::parse(&format!("{web}/api/llm/anthropic")).unwrap(),
        ),
    );
    let mut queue = Queue {
        pool: pool.clone(),
        encryption: encryption.clone(),
        executor,
        running: None,
    };
    let outcome = AssertUnwindSafe(exercise(
        pool, encryption, client, &web, &room, &probe, &mut queue,
    ))
    .catch_unwind()
    .await;
    cancellation.cancel();
    let shutdown = queue.stop().await;
    server.abort();
    upstream.abort();
    sqlx::query("UPDATE llm_providers SET deleted_at=clock_timestamp() WHERE id=$1")
        .bind(room.provider_id)
        .execute(pool)
        .await
        .unwrap();
    if let Err(failure) = outcome {
        resume_unwind(failure);
    }
    shutdown.expect("Claude queue did not stop");
}

async fn exercise(
    pool: &PgPool,
    encryption: &Encryption,
    client: &Client,
    web: &str,
    room: &Room,
    probe: &PreviousTurn,
    queue: &mut Queue,
) {
    let profile: i32 = sqlx::query_scalar(
        "INSERT INTO public.llm_profiles(code,label,text_standard_llm_id,created_at,updated_at)
         VALUES($1,'Retained List fixture',$2,now(),now()) RETURNING id",
    )
    .bind(format!("retained-list-{}", room.id))
    .bind(room.model_id)
    .fetch_one(pool)
    .await
    .unwrap();
    sqlx::query(
        "UPDATE public.agents SET agent_driver='claude_embedded',profile_id=$2 WHERE id=$1",
    )
    .bind(room.agent_id)
    .bind(profile)
    .execute(pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO public.services(code,label,description,connection_schema)
         VALUES('agent','Agent','','{}') ON CONFLICT(code) DO NOTHING",
    )
    .execute(pool)
    .await
    .unwrap();
    let connection: i32 = sqlx::query_scalar(
        "INSERT INTO public.connections(service_id,agent_id,active)
         SELECT id,$1,true FROM public.services WHERE code='agent' RETURNING id",
    )
    .bind(room.agent_id)
    .fetch_one(pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO public.connection_function_state(connection_id,function_name,enabled,state)
         VALUES($1,'team_list',true,'enabled'),($1,'team_members',false,'disabled')",
    )
    .bind(connection)
    .execute(pool)
    .await
    .unwrap();
    let token = browser_token(pool, room, client, web).await;
    let first = chat(client, pool, web, room, &token, PRIOR_PROMPT).await;
    queue.start();
    assert_eq!(
        wait_deep_resolution(pool, first.submission_id).await,
        ("completed".into(), None)
    );
    queue.stop().await.unwrap();
    let (active, archived, checkpoint): (String, String, String) = sqlx::query_as(
        "SELECT s.native_history,d.encrypted_native_history,d.encrypted_checkpoint
         FROM public.deep_submissions d JOIN public.deep_sessions s ON s.id=d.session_id WHERE d.id=$1",
    ).bind(first.submission_id).fetch_one(pool).await.unwrap();
    assert_eq!(active, archived);
    let old_sdk = super::super::super::claude_history::History::read(
        encryption,
        &archived,
        first.session_id,
        room.agent_id,
        room.requester,
    )
    .unwrap()
    .tape
    .id;
    let old_content = probe.requests.lock().unwrap()[1]["messages"].to_string();
    assert!(old_content.contains(PRIOR_CALL));
    assert_eq!(tool_uses(pool, &first).await, 1);
    sqlx::query(
        "UPDATE public.connection_function_state SET state='ask',enabled=true
         WHERE connection_id=$1 AND function_name=$2",
    )
    .bind(connection)
    .bind(probe.asked.name())
    .execute(pool)
    .await
    .unwrap();
    let current = chat(
        client,
        pool,
        web,
        room,
        &token,
        "Demande l’autorisation pour cette lecture.",
    )
    .await;
    assert_eq!(current.session_id, first.session_id);
    queue.start();
    assert_eq!(
        wait_deep_resolution(pool, current.submission_id).await,
        ("waiting_approval".into(), None)
    );
    let pending = decision(pool, &current).await;
    assert_eq!(pending.capability_name, probe.asked.name());
    assert_eq!(pending.status, "pending");
    assert!(!pending.claimed && pending.encrypted_receipt.is_none());
    let sealed: String =
        sqlx::query_scalar("SELECT encrypted_checkpoint FROM public.deep_submissions WHERE id=$1")
            .bind(current.submission_id)
            .fetch_one(pool)
            .await
            .unwrap();
    let waiting = Checkpoint::read_encrypted(
        &sealed,
        encryption,
        current.driver.code(),
        &current.submission_id.to_string(),
    )
    .unwrap()
    .into_value();
    let capsule = &waiting["data"]["rust_pending_team_list"];
    let tape: PendingToolSession = serde_json::from_value(capsule["tape"].clone()).unwrap();
    assert_ne!(tape.id(), old_sdk);
    assert_eq!(capsule["call"]["provider_id"], TOOL_USE);
    assert!(capsule["list_prefix"].is_null());
    assert_eq!(operations(pool, &current).await, (2, 1, 1, 1));
    assert_eq!(probe.requests.lock().unwrap().len(), 3);
    let answer = client
        .post(format!(
            "{web}/api/services/action-authorizations/{}/answer",
            pending.id
        ))
        .bearer_auth(&token)
        .json(&json!({"approved":true}))
        .send()
        .await
        .unwrap();
    assert_eq!(answer.status(), StatusCode::OK);
    let (final_state, result) = tokio::time::timeout(Duration::from_secs(25), async {
        loop {
            let terminal: (String, Option<String>) = sqlx::query_as(
                "SELECT d.state,m.text FROM public.deep_submissions d
                 LEFT JOIN public.messenger_messages m ON m.id=d.response_message_id WHERE d.id=$1",
            )
            .bind(current.submission_id)
            .fetch_one(pool)
            .await
            .unwrap();
            if !matches!(terminal.0.as_str(), "waiting_approval" | "running") {
                break terminal;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .unwrap();
    assert_eq!(
        (final_state.as_str(), result.as_deref()),
        ("completed", Some(ANSWER))
    );
    let finalized = decision(pool, &current).await;
    assert_eq!(finalized.status, "completed");
    let receipt = encryption
        .decrypt(finalized.encrypted_receipt.as_deref().unwrap())
        .unwrap();
    let receipt: Value = serde_json::from_str(&receipt).unwrap();
    {
        let requests = probe.requests.lock().unwrap();
        assert_eq!(requests.len(), 4);
        assert!(!requests[2]["messages"].to_string().contains("tool_result"));
        for request in &requests[2..] {
            let messages = request["messages"].to_string();
            assert!(messages.contains(PRIOR_PROMPT) && messages.contains(PRIOR_ANSWER));
            assert!(!messages.contains(PRIOR_CALL));
        }
        let blocks: Vec<_> = requests[3]["messages"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|message| message["content"].as_array())
            .flatten()
            .collect();
        let result = blocks
            .into_iter()
            .find(|block| block["tool_use_id"] == TOOL_USE)
            .unwrap();
        let content = &result["content"];
        assert!(
            content == &receipt["content"]
                || content == &json!([{"type":"text","text":receipt["content"]}])
        );
    }
    let preserved: (String, String) = sqlx::query_as(
        "SELECT encrypted_native_history,encrypted_checkpoint FROM public.deep_submissions WHERE id=$1",
    ).bind(first.submission_id).fetch_one(pool).await.unwrap();
    assert_eq!(preserved, (archived, checkpoint));
    assert_eq!(operations(pool, &first).await, (2, 1, 2, 0));
    assert_eq!(operations(pool, &current).await, (2, 2, 2, 1));
    assert_eq!(tool_uses(pool, &first).await, 1);
    assert_eq!(tool_uses(pool, &current).await, 1);
}

async fn chat(
    client: &Client,
    pool: &PgPool,
    web: &str,
    room: &Room,
    token: &str,
    prompt: &str,
) -> DeepClaim {
    let response = client.post(format!("{web}/api/chat/rooms/{}/messages",room.id))
        .bearer_auth(token)
        .json(&json!({"client_message_id":Uuid::new_v4(),"text":format!("@deep {prompt}"),"text_format":"composer"}))
        .send().await.unwrap();
    let status = response.status();
    let body: Value = response.json().await.unwrap();
    assert_eq!(status, StatusCode::CREATED, "{body:?}");
    let (session_id, submission_id, lease_token, admission): (Uuid, Uuid, Uuid, Value) = sqlx::query_as(
        "SELECT session_id,id,lease_token,inference_admission FROM public.deep_submissions WHERE message_id=$1",
    ).bind(serde_json::from_value::<Uuid>(body["id"].clone()).unwrap()).fetch_one(pool).await.unwrap();
    DeepClaim {
        session_id,
        submission_id,
        lease_token,
        agent_id: room.agent_id,
        model_id: room.model_id,
        model_code: room.model_code.clone(),
        reasoning_effort: admission["reasoning_effort"].as_str().map(str::to_owned),
        request_limit: admission["request_limit"]
            .as_u64()
            .map(|limit| u32::try_from(limit).unwrap()),
        driver: DeepDriver::ClaudeEmbedded,
    }
}
