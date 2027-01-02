use super::*;

use std::panic::{AssertUnwindSafe, resume_unwind};

use futures_util::FutureExt;

use crate::app::services::team_directory::{self, WIRE_NAME};

#[path = "team_directory/agents.rs"]
mod agents;
#[path = "team_directory/native.rs"]
mod native;
#[path = "team_directory/members.rs"]
mod members;

const TOOL_USE: &str = "toolu_synthetic_directory";
const ANSWER: &str = "Équipe synthétique trouvée";

struct ProviderProbe {
    calls: AtomicUsize,
    team_name: String,
    search: String,
}

async fn directory_provider(
    State(probe): State<Arc<ProviderProbe>>,
    Json(request): Json<Value>,
) -> impl IntoResponse {
    let tools = request["tools"]
        .as_array()
        .expect("Claude advertises the scoped MCP tool");
    assert_eq!(tools.len(), 1);
    assert_eq!(tools[0]["name"], WIRE_NAME);
    assert_eq!(tools[0]["input_schema"], team_directory::input_schema());
    let call = probe.calls.fetch_add(1, Ordering::SeqCst);
    if call == 1 {
        // Verify the exact source lease is refreshed after the callback commits.
        tokio::time::sleep(Duration::from_secs(6)).await;
    }
    let (block, delta, reason) = if call == 0 {
        (
            json!({"type":"tool_use","id":TOOL_USE,"name":WIRE_NAME,"input":{}}),
            json!({"type":"input_json_delta","partial_json":json!({"search":probe.search,"limit":"1"}).to_string()}),
            "tool_use",
        )
    } else {
        assert!(matches!(call, 1 | 2), "Unexpected provider POST {call}");
        let messages = request["messages"].as_array().unwrap();
        assert!(
            messages.iter().any(|message| {
                message["role"] == "assistant"
                    && message["content"].as_array().is_some_and(|blocks| {
                        blocks.iter().any(|block| {
                            block["type"] == "tool_use"
                                && block["id"] == TOOL_USE
                                && block["name"] == WIRE_NAME
                                && block["input"]["limit"] == 1
                                && block["input"]["search"] == probe.search
                        })
                    })
            }),
            "Provider POST {call} has no retained directory call: {:?}",
            message_shapes(messages)
        );
        if call == 2 {
            let current = messages.iter().rfind(|m| m["role"] != "system").unwrap();
            assert_eq!(current["role"], "user");
            let content = current["content"].to_string();
            assert!(content.contains("Rappelle le résultat."));
        }
        assert!(
            messages.iter().any(|message| {
                message["role"] == "user"
                    && message["content"].as_array().is_some_and(|blocks| {
                        blocks.iter().any(|block| {
                            block["type"] == "tool_result"
                                && block["tool_use_id"] == TOOL_USE
                                && block["is_error"] != true
                                && block["content"].to_string().contains(&probe.team_name)
                        })
                    })
            }),
            "Provider POST {call} has no retained directory receipt: {:?}",
            message_shapes(messages)
        );
        (
            json!({"type":"text","text":""}),
            json!({"type":"text_delta","text":ANSWER}),
            "end_turn",
        )
    };
    directory_sse(call, block, delta, reason)
}

fn directory_sse(call: usize, block: Value, delta: Value, reason: &str) -> impl IntoResponse {
    let frames = [
        json!({"type":"message_start","message":{"type":"message","id":format!("msg_directory_{call}"),
            "role":"assistant","model":"fixture-model","content":[],"stop_reason":null,"stop_sequence":null,
            "usage":{"input_tokens":11,"output_tokens":0}}}),
        json!({"type":"content_block_start","index":0,"content_block":block}),
        json!({"type":"content_block_delta","index":0,"delta":delta}),
        json!({"type":"content_block_stop","index":0}),
        json!({"type":"message_delta","delta":{"stop_reason":reason,"stop_sequence":null},"usage":{"output_tokens":4}}),
        json!({"type":"message_stop"}),
    ];
    let body: String = frames
        .iter()
        .map(|event| {
            format!(
                "event: {}\ndata: {event}\n\n",
                event["type"].as_str().unwrap()
            )
        })
        .collect();
    ([("content-type", "text/event-stream")], body)
}

fn message_shapes(messages: &[Value]) -> Vec<(&str, Vec<&str>)> {
    messages
        .iter()
        .map(|message| {
            let role = message["role"].as_str().unwrap_or("unknown");
            let blocks = match message["content"].as_array() {
                Some(content) => content
                    .iter()
                    .map(|block| block["type"].as_str().unwrap_or("unknown"))
                    .collect(),
                None => vec!["text"],
            };
            (role, blocks)
        })
        .collect()
}

#[tokio::test]
#[ignore = "requires synchronized disposable PostgreSQL and the pinned Claude Agent executable"]
async fn postgres_agent_official_claude_deep_commits_one_scoped_directory_read() {
    let pool = test_pool().await;
    let root = Scratch::new();
    let binary = std::env::var_os("GALARIS_TEST_CLAUDE_CLI").expect("set the bundled CLI path");
    let upstream = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = upstream.local_addr().unwrap();
    let search = Uuid::new_v4().simple().to_string();
    let team_name = format!("Équipe synthétique {search}");
    let probe = Arc::new(ProviderProbe {
        calls: AtomicUsize::new(0),
        team_name,
        search,
    });
    let provider = Router::new()
        .route("/v1/messages", post(directory_provider))
        .route(
            "/v1/messages/count_tokens",
            post(|| async { Json(json!({"input_tokens":11})) }),
        )
        .with_state(probe.clone());
    let upstream = tokio::spawn(async move { axum::serve(upstream, provider).await.unwrap() });

    let room = Room::create(&pool, &format!("http://{address}/v1")).await;
    let encryption = Arc::new(
        Encryption::from_master_key(
            Some("synthetic master key for directory qualification"),
            false,
        )
        .unwrap(),
    );
    sqlx::query("UPDATE llm_providers SET catalog_code='anthropic-api', api_key=$2 WHERE id=$1")
        .bind(room.provider_id)
        .bind(encryption.encrypt("synthetic-directory-credential"))
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO public.services (code, label, description, connection_schema)
         VALUES ('agent', 'Agent', '', '{}') ON CONFLICT (code) DO NOTHING",
    )
    .execute(&pool)
    .await
    .unwrap();
    let provider_id = room.provider_id;
    let outcome = AssertUnwindSafe(qualify_directory_history(
        pool.clone(),
        room,
        root,
        binary.into(),
        encryption,
        probe,
    ))
    .catch_unwind()
    .await;
    upstream.abort();
    sqlx::query("UPDATE llm_providers SET deleted_at = clock_timestamp() WHERE id = $1")
        .bind(provider_id)
        .execute(&pool)
        .await
        .unwrap();
    if let Err(failure) = outcome {
        resume_unwind(failure);
    }
}

async fn qualify_directory_history(
    pool: PgPool,
    room: Room,
    root: Scratch,
    binary: PathBuf,
    encryption: Arc<Encryption>,
    probe: Arc<ProviderProbe>,
) {
    let directory_connection: i32 = sqlx::query_scalar(
        "INSERT INTO public.connections (service_id, agent_id, active)
         SELECT id, $1, true FROM public.services WHERE code = 'agent' RETURNING id",
    )
    .bind(room.agent_id)
    .fetch_one(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO public.connection_function_state (connection_id, function_name, enabled, state)
         VALUES ($1, 'team_list', true, 'enabled')",
    ).bind(directory_connection).execute(&pool).await.unwrap();
    let team_id: i32 = sqlx::query_scalar("INSERT INTO public.agent_groups (name, description) VALUES ($1, 'Qualification synthétique') RETURNING id")
        .bind(&probe.team_name).fetch_one(&pool).await.unwrap();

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
    sqlx::query(
        "UPDATE deep_submissions SET inference_admission = inference_admission || $2 WHERE id = $1",
    )
    .bind(deep.submission_id)
    .bind(json!({"tool_call_limit":1,"tool_calls_used":0}))
    .execute(&pool)
    .await
    .unwrap();
    let mut request = room.request(deep.origin(), deep.submission_id, "conversation.deep");
    request.prompt = "Recherche une équipe dans l’annuaire.".into();
    request.deadline_seconds = Some(25.0);
    let store = InferenceStore::new(pool.clone());
    let executor = Arc::new(ClaudeExecution::new(
        pool.clone(),
        encryption.clone(),
        binary,
        root.path().to_owned(),
    ));
    let mut group_lock = pool.begin().await.unwrap();
    sqlx::query("LOCK TABLE public.agent_groups IN ACCESS EXCLUSIVE MODE NOWAIT")
        .execute(&mut *group_lock)
        .await
        .unwrap();
    let lock_observer = pool.clone();
    let release_directory = tokio::spawn(async move {
        tokio::time::timeout(Duration::from_secs(8), async {
            loop {
                let waiting: bool = sqlx::query_scalar(
                    "SELECT EXISTS (SELECT FROM pg_locks WHERE relation='public.agent_groups'::regclass
                                    AND mode='AccessShareLock' AND NOT granted)",
                )
                .fetch_one(&lock_observer)
                .await
                .unwrap();
                if waiting {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(40)).await;
            }
        })
        .await
        .expect("the directory read did not block on the synthetic lock");
        // The MCP callback has the room lock when its heartbeat attempts to
        // renew. Releasing this lock must let the callback and heartbeat finish.
        tokio::time::sleep(Duration::from_secs(6)).await;
        group_lock.rollback().await.unwrap();
    });
    queue_deep_fixture(&pool, &store, &encryption, deep.clone(), &request).await;
    let worker = tokio::spawn(claude_queue::serve(
        pool.clone(),
        encryption.clone(),
        executor.clone(),
        cancellation.clone(),
    ));

    let resolution = wait_deep_resolution(&pool, deep.submission_id).await;
    release_directory.await.unwrap();
    let logical = store.read(deep.lease_token).await.unwrap();
    assert_eq!(resolution, ("completed".into(), None), "{logical:?}");
    assert_eq!(probe.calls.load(Ordering::SeqCst), 2);
    assert_eq!(logical.status, InferenceState::Completed);
    let result = logical.attempts[0].result.as_ref().unwrap();
    assert_eq!(result["result"], ANSWER);
    assert_eq!(result["usage"]["requests"], 2);
    assert_eq!(result["usage"]["tool_calls"], 1);
    assert_eq!(result["tools_used"], json!(["team_list"]));
    let activity: Vec<Value> = sqlx::query_scalar(
        "SELECT payload FROM deep_events WHERE submission_id=$1 AND kind='activity'
         AND payload->>'type'='tool' ORDER BY sequence",
    )
    .bind(deep.submission_id)
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(activity.len(), 2, "{activity:?}");
    assert_eq!(activity[0]["activity_state"], "running");
    assert_eq!(activity[1]["activity_state"], "completed");
    assert!(activity[0]["activity_ref"].is_string());
    assert_eq!(activity[0]["activity_ref"], activity[1]["activity_ref"]);
    assert!(!format!("{activity:?}").contains(TOOL_USE));
    let (checkpoint, admission): (String, Value) = sqlx::query_as(
        "SELECT encrypted_checkpoint, inference_admission FROM public.deep_submissions WHERE id=$1",
    )
    .bind(deep.submission_id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(admission["tool_calls_used"], 1);
    assert!(!checkpoint.contains(probe.team_name.as_str()));
    let evidence = crate::app::conversation::execution_port::checkpoint::Checkpoint::read_encrypted(
        &checkpoint,
        &encryption,
        "claude_embedded",
        &deep.submission_id.to_string(),
    )
    .unwrap()
    .into_value();
    assert_eq!(evidence["data"]["effects"][0]["tool_call_id"], TOOL_USE);
    assert_eq!(evidence["data"]["effects"][0]["status"], "completed");
    let history: String =
        sqlx::query_scalar("SELECT native_history FROM deep_sessions WHERE id = $1")
            .bind(deep.session_id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert!(!history.contains(probe.team_name.as_str()));
    let original = claude_history::History::read(
        &encryption,
        &history,
        deep.session_id,
        room.agent_id,
        room.requester,
    )
    .unwrap();
    assert_eq!(original.tape.tools().unwrap().len(), 1);
    assert_eq!(original.tape.tools().unwrap()[0].id, TOOL_USE);

    let (next, anchor) = room
        .deep_in_session(&pool, DeepDriver::ClaudeEmbedded, deep.session_id)
        .await;
    enable_directory_budget(&pool, &next).await;
    let mut request = room.request(next.origin(), next.submission_id, "conversation.deep");
    request.prompt = "Rappelle le résultat.".into();
    queue_deep_fixture(&pool, &store, &encryption, next.clone(), &request).await;
    let resolution = wait_deep_resolution(&pool, next.submission_id).await;
    let resumed = store.read(next.lease_token).await.unwrap();
    assert_eq!(
        resolution,
        ("completed".into(), None),
        "Claude resumed turn status {:?}: {}",
        resumed.status,
        resumed.attempts[0]
            .result
            .as_ref()
            .and_then(|result| result["metadata"]["error"].as_str())
            .unwrap_or("no terminal error"),
    );
    assert_eq!(
        resumed.attempts[0].result.as_ref().unwrap()["usage"]["tool_calls"],
        0
    );
    let (history, linked, checkpoint): (String, String, Option<String>) = sqlx::query_as(
        "SELECT s.native_history, m.reply_to, d.encrypted_checkpoint FROM deep_sessions s
         JOIN deep_submissions d ON d.session_id = s.id
         JOIN messenger_messages m ON m.id = d.response_message_id WHERE d.id = $1",
    )
    .bind(next.submission_id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(linked, anchor.to_string());
    assert!(checkpoint.is_none());
    let continued = claude_history::History::read(
        &encryption,
        &history,
        deep.session_id,
        room.agent_id,
        room.requester,
    )
    .unwrap();
    assert_eq!(continued.tape.id, original.tape.id);
    assert_eq!(
        continued.tape.tools().unwrap(),
        original.tape.tools().unwrap()
    );
    cancellation.cancel();
    worker.await.unwrap();

    let (withdrawn, _) = room
        .deep_in_session(&pool, DeepDriver::ClaudeEmbedded, deep.session_id)
        .await;
    enable_directory_budget(&pool, &withdrawn).await;
    let request = room.request(
        withdrawn.origin(),
        withdrawn.submission_id,
        "conversation.deep",
    );
    queue_deep_fixture(&pool, &store, &encryption, withdrawn.clone(), &request).await;
    sqlx::query("UPDATE agent_groups SET deleted_at = clock_timestamp() WHERE id = $1")
        .bind(team_id)
        .execute(&pool)
        .await
        .unwrap();
    let stop = CancellationToken::new();
    let worker = tokio::spawn(claude_queue::serve(
        pool.clone(),
        encryption.clone(),
        executor,
        stop.clone(),
    ));
    assert_eq!(
        wait_deep_resolution(&pool, withdrawn.submission_id).await,
        ("interrupted".into(), None)
    );
    stop.cancel();
    worker.await.unwrap();
    assert_eq!(probe.calls.load(Ordering::SeqCst), 3);
    assert_eq!(
        sqlx::query_scalar::<_, i64>(
            "SELECT count(*) FROM llm_calls WHERE deep_submission_id = $1"
        )
        .bind(withdrawn.submission_id)
        .fetch_one(&pool)
        .await
        .unwrap(),
        0
    );
    gateway.abort();
    sqlx::query("UPDATE public.llm_providers SET deleted_at=clock_timestamp() WHERE id=$1")
        .bind(room.provider_id).execute(&pool).await.unwrap();
}

async fn enable_directory_budget(pool: &PgPool, deep: &DeepClaim) {
    sqlx::query(
        "UPDATE deep_submissions SET inference_admission = inference_admission || $2 WHERE id = $1",
    )
    .bind(deep.submission_id)
    .bind(json!({"tool_call_limit":1,"tool_calls_used":0}))
    .execute(pool)
    .await
    .unwrap();
}
