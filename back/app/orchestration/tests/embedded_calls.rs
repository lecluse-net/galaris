use futures_util::StreamExt;
use std::{
    fs::DirBuilder,
    net::SocketAddr,
    os::unix::fs::DirBuilderExt,
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};

use axum::{
    Json, Router,
    http::{HeaderMap, StatusCode},
    routing::post,
};
use serde_json::{Value, json};
use tokio::net::TcpListener;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::{
    app::{
        orchestration::claude::{ClaudeConfig, ClaudeDriver, ClaudeGrant},
        inference::contracts::{
            AIResult, DriverEvent, InferenceDriver, InferenceError, InferenceRequest,
            ModelParameters, Output,
        },
        inference::{
            embedded_receipts::EmbeddedReceiptScope,
            store::{InferenceAuthority, InferenceStore, files, hydrate_trace},
        },
        orchestration::work::inference::{WorkClaim, WorkDriver},
    },
    core::{database, http::AppState, crypto::Encryption, settings::Settings},
};

use crate::app::inference::embedded_anthropic::{EmbeddedOrigin, routes};

#[path = "embedded_calls/deep_pause.rs"]
mod deep_pause;

const WIRE_MODEL: &str = "claude-sonnet-4-6";
const EFFECTIVE_MODEL: &str = "synthetic-native-model";
const PROVIDER_KEY: &str = "synthetic-native-provider-key";

async fn assert_private_trace(
    pool: &sqlx::PgPool,
    call: Uuid,
    run: Uuid,
    attempt: Uuid,
) -> String {
    let rows: Vec<(Value, Value)> = sqlx::query_as(
        "SELECT to_jsonb(c), e.payload FROM llm_calls c
         JOIN llm_call_events e ON e.call_id=c.id
         WHERE c.id=$1 ORDER BY e.sequence",
    )
    .bind(call)
    .fetch_all(pool)
    .await
    .unwrap();
    assert_eq!(
        rows.len(),
        2,
        "only request and terminal receipts belong in SQL"
    );
    assert_eq!(rows[0].1["kind"], "request");
    assert_eq!(rows[1].1["kind"], "result");
    for (physical, event) in rows {
        assert!(physical["inference_attempt_id"].is_null());
        assert_eq!(
            event["producer"],
            json!({
                "level":"llm_call","call_id":call,
                "parent":{"call_id":run,"attempt_id":attempt}
            })
        );
        for value in [physical, event] {
            let stored = value.to_string();
            for content in ["Synthetic question", "Synthetic reply", PROVIDER_KEY] {
                assert!(!stored.contains(content), "inline Claude payload in SQL");
            }
        }
    }
    let mut db = pool.acquire().await.unwrap();
    let trace = hydrate_trace(&mut db, call)
        .await
        .unwrap()
        .expect("private Claude trace");
    assert!(
        trace["prompt"]
            .as_str()
            .unwrap()
            .contains("Synthetic question")
    );
    assert_eq!(trace["response_text"], "Synthetic reply");
    assert!(!trace.to_string().contains(PROVIDER_KEY));
    trace["response_text"].as_str().unwrap().to_owned()
}

fn proposal_reply() -> String {
    use crate::app::services::team_directory::WIRE_NAME;

    let frames = [
        json!({"type":"message_start", "message":{
            "type":"message", "id":"msg_synthetic_proposal", "role":"assistant",
            "model":EFFECTIVE_MODEL, "content":[], "stop_reason":null, "stop_sequence":null,
            "usage":{"input_tokens":11,"output_tokens":0}
        }}),
        json!({"type":"content_block_start","index":0,"content_block":{
            "type":"tool_use","id":"toolu_synthetic_proposal","name":WIRE_NAME,"input":{}
        }}),
        json!({"type":"content_block_delta","index":0,"delta":{
            "type":"input_json_delta","partial_json":json!({"search":"synthetic approval target","limit":1}).to_string()
        }}),
        json!({"type":"content_block_stop","index":0}),
        json!({"type":"message_delta","delta":{"stop_reason":"tool_use","stop_sequence":null},
            "usage":{"output_tokens":4}}),
        json!({"type":"message_stop"}),
    ];
    frames
        .iter()
        .map(|frame| {
            format!(
                "event: {}\ndata: {frame}\n\n",
                frame["type"].as_str().unwrap()
            )
        })
        .collect()
}

#[tokio::test]
#[ignore = "requires the synchronized disposable Rust integration database"]
async fn postgres_embedded_claude_loopback_checks_authority_and_settles_physical_calls() {
    let settings = Settings::from_env().unwrap();
    assert_eq!(settings.app_env, "test");
    assert_eq!(settings.database.name, "rust_test");
    let pool = database::pool(&settings.database);
    let official_cli = std::env::var_os("GALARIS_TEST_CLAUDE_CLI").map(PathBuf::from);
    let request_limit = 1 + u32::from(official_cli.is_some());

    let provider_socket = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let provider_address = provider_socket.local_addr().unwrap();
    let generation_requests = Arc::new(AtomicUsize::new(0));
    let count_requests = Arc::new(AtomicUsize::new(0));
    let observed_generations = generation_requests.clone();
    let observed_counts = count_requests.clone();
    let provider = Router::new()
        .route("/v1/messages", post(move |headers: HeaderMap, Json(body): Json<Value>| {
            let requests = observed_generations.clone();
            async move {
                assert_eq!(headers["x-api-key"], PROVIDER_KEY);
                assert_eq!(headers["anthropic-version"], "2023-06-01");
                assert_eq!(body["model"], EFFECTIVE_MODEL);
                assert_eq!(body["stream"], true);
                assert!(body["max_tokens"].as_u64().is_some_and(|tokens| tokens > 0));
                assert!(body["messages"].to_string().contains("Synthetic question"));
                requests.fetch_add(1, Ordering::SeqCst);
                if body["tools"].as_array().is_some_and(|tools| !tools.is_empty()) {
                    use crate::app::services::team_directory;
                    assert_eq!(body["tools"].as_array().unwrap().len(), 1);
                    assert_eq!(body["tools"][0]["name"], team_directory::WIRE_NAME);
                    assert_eq!(body["tool_choice"], json!({"type":"auto","disable_parallel_tool_use":true}));
                    return ([("content-type", "text/event-stream")], proposal_reply());
                }
                (
                    [("content-type", "text/event-stream; charset=utf-8")],
                    concat!(
                            "event: message_start\ndata: {\"type\":\"message_start\",\"message\":{\"type\":\"message\",\"id\":\"msg_synthetic\",\"role\":\"assistant\",\"model\":\"synthetic-native-model\",\"content\":[],\"stop_reason\":null,\"stop_sequence\":null,\"usage\":{\"input_tokens\":100,\"output_tokens\":0}}}\n\n",
                        "event: content_block_start\ndata: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"text\",\"text\":\"\"}}\n\n",
                        "event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"Synthetic reply\"}}\n\n",
                        "event: content_block_stop\ndata: {\"type\":\"content_block_stop\",\"index\":0}\n\n",
                        "event: message_delta\ndata: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"end_turn\"},\"usage\":{\"output_tokens\":30}}\n\n",
                        "event: message_stop\ndata: {\"type\":\"message_stop\"}\n\n",
                    ).into(),
                )
            }
        }))
        .route("/v1/messages/count_tokens", post(move |headers: HeaderMap, Json(body): Json<Value>| {
            let requests = observed_counts.clone();
            async move {
                assert_eq!(headers["x-api-key"], PROVIDER_KEY);
                assert_eq!(body["model"], EFFECTIVE_MODEL);
                assert!(body.get("stream").is_none());
                assert!(body.get("max_tokens").is_none());
                requests.fetch_add(1, Ordering::SeqCst);
                Json(json!({"input_tokens":113}))
            }
        }));
    let provider_server = tokio::spawn(async move { axum::serve(provider_socket, provider).await });

    let encryption = Arc::new(
        Encryption::from_master_key(Some("synthetic loopback fixture encryption"), false).unwrap(),
    );
    let sequence = Uuid::new_v4().simple().to_string();
    let work_id = Uuid::new_v4();
    let attempt_id = Uuid::new_v4();
    let run_id = Uuid::new_v4();
    let lease = Uuid::new_v4();
    let mut transaction = pool.begin().await.unwrap();
    let requester: i32 = sqlx::query_scalar(
        "INSERT INTO users (email, hashed_password, is_active) VALUES ($1,'synthetic',TRUE) RETURNING id",
    ).bind(format!("claude-{sequence}@example.invalid")).fetch_one(&mut *transaction).await.unwrap();
    let title: i32 = sqlx::query_scalar(
        "INSERT INTO titles (label, gender) VALUES ('Synthetic','F') RETURNING id",
    )
    .fetch_one(&mut *transaction)
    .await
    .unwrap();
    let agent_id: i32 = sqlx::query_scalar(
        "INSERT INTO agents (code, user_id, title_id, first_name, last_name, agent_driver)
         VALUES ($1,$2,$3,'Synthetic','Claude','claude_embedded') RETURNING id",
    )
    .bind(format!("claude-{sequence}"))
    .bind(requester)
    .bind(title)
    .fetch_one(&mut *transaction)
    .await
    .unwrap();
    let provider_id: i32 = sqlx::query_scalar(
        "INSERT INTO llm_providers (name, catalog_code, base_url, api_key, max_concurrent_calls)
         VALUES ($1,'anthropic-api',$2,$3,1) RETURNING id",
    )
    .bind(format!("Synthetic Claude {sequence}"))
    .bind(format!("http://{provider_address}/v1"))
    .bind(encryption.encrypt(PROVIDER_KEY))
    .fetch_one(&mut *transaction)
    .await
    .unwrap();
    let model_code = format!("claude-model-{sequence}");
    let model_id: i32 = sqlx::query_scalar(
        "INSERT INTO llms (llm_provider_id,code,llm_name,label,cost_per_input_token,cost_per_output_token)
         VALUES ($1,$2,$3,'Synthetic native model',2,3) RETURNING id",
    ).bind(provider_id).bind(&model_code).bind(EFFECTIVE_MODEL)
        .fetch_one(&mut *transaction).await.unwrap();
    let binding = json!({
        "request_run_id": run_id,
        "driver_code": "claude_embedded",
        "model_id": model_id,
        "model_code": model_code,
        "reasoning_effort": null,
        "executor_profile_effort": "standard",
        "request_limit": request_limit,
    });
    sqlx::query(
        "INSERT INTO work (id,label,status,ai,cost,agent_id,requester_user_id,lease_token,lease_expires_at,data)
         VALUES ($1,'Synthetic Claude work','EXEC',TRUE,0,$2,$3,$4,clock_timestamp()+interval '10 minutes',$5)",
    ).bind(work_id).bind(agent_id).bind(requester).bind(lease).bind(json!({"_agent_run_identity": binding}))
        .execute(&mut *transaction).await.unwrap();
    sqlx::query(
        "INSERT INTO work_attempts (id,work_id,attempt_number,phase,status,worker_id,lease_token,data)
         VALUES ($1,$2,1,'EXEC','CLAIMED','synthetic',$3,$4)",
    ).bind(attempt_id).bind(work_id).bind(lease).bind(json!({"agent_run": binding}))
        .execute(&mut *transaction).await.unwrap();
    let claim = WorkClaim {
        work_id,
        attempt_id,
        run_id,
        agent_id,
        model_id,
        model_code,
        reasoning_effort: None,
        executor_profile_effort: Some("standard".into()),
        request_limit: Some(request_limit),
        driver: WorkDriver::ClaudeEmbedded,
    };
    let missed_lease =
        EmbeddedOrigin::from_work_lease(&claim, Some(WIRE_MODEL.into()), Uuid::new_v4());
    assert!(matches!(
        missed_lease.mint(&mut transaction, &encryption).await,
        Err(crate::app::inference::contracts::InferenceError::Forbidden)
    ));
    let store = InferenceStore::new(pool.clone());
    let inference_id = Uuid::new_v4();
    let request = InferenceRequest {
        run_id,
        llm_id: model_id,
        origin: claim.origin(),
        prompt: "Synthetic question".into(),
        system_prompt: String::new(),
        history: Vec::new(),
        parameters: ModelParameters::default(),
        output: Output::Text,
        purpose: "agent.exec".into(),
        deadline_seconds: None,
    };
    let mut input = json!(request);
    input["agent_id"] = json!(agent_id);
    input["execution"] = json!({"level":"agent_run","format":"plain"});
    let authority = InferenceAuthority {
        requester_user_id: Some(requester),
        source_kind: Some("work".into()),
        source_id: Some(work_id.to_string()),
        origin_claim: Some(json!({
            "inference_id":inference_id,"claim":claim,"lease_token":lease
        })),
        manual_driver: true,
        ..Default::default()
    };
    store
        .create_execution_in(&mut transaction, inference_id, &input, &authority, false, None)
        .await
        .unwrap();
    transaction.commit().await.unwrap();
    let parent = store.claim(inference_id).await.unwrap().unwrap();
    let inference_attempt = parent.lease.attempt_id;
    let mut transaction = pool.begin().await.unwrap();
    let admitted_at = sqlx::query_scalar("SELECT clock_timestamp()")
        .fetch_one(&mut *transaction)
        .await
        .unwrap();
    let origin = EmbeddedOrigin::from_work_lease(&claim, Some(WIRE_MODEL.into()), lease)
        .for_inference_attempt(inference_attempt);
    assert!(matches!(
        origin
            .mint_with_team_directory(&mut transaction, &encryption)
            .await,
        Err(crate::app::inference::contracts::InferenceError::Forbidden)
    ));
    let credential = origin.mint(&mut transaction, &encryption).await.unwrap();
    let stale = EmbeddedOrigin::from_work_lease(&claim, Some(WIRE_MODEL.into()), lease)
        .for_inference_attempt(Uuid::new_v4())
        .mint(&mut transaction, &encryption)
        .await
        .unwrap();
    transaction.commit().await.unwrap();

    let socket = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let gateway_url = format!("http://{}/api/llm/anthropic", socket.local_addr().unwrap());
    let base = format!("{gateway_url}/v1");
    let shutdown = CancellationToken::new();
    let state = AppState {
        pool: pool.clone(),
        encryption: Some(encryption.clone()),
        secure_cookies: false,
        shutdown: shutdown.clone(),
    };
    use crate::{
        app::{inference::{model_admission, worker}, signals},
        WEBSOCKET_POLICIES,
        core::websocket::{self, Wakeup},
    };
    let ready = Arc::new(tokio::sync::Notify::new());
    let (_router, _io) = websocket::attach_with_wakeups(
        Router::new(),
        state.clone(),
        "https://example.invalid",
        &WEBSOCKET_POLICIES,
        vec![
            signals::wakeup(),
            worker::capacity_wakeup(),
            Wakeup::Notice("test.ready", ready.clone()),
        ],
    );
    tokio::time::timeout(Duration::from_secs(5), ready.notified()).await.unwrap();
    assert!(signals::online());
    let gateway = routes().with_state(state);
    let shutdown_signal = shutdown.clone();
    let server = tokio::spawn(async move {
        axum::serve(
            socket,
            gateway.into_make_service_with_connect_info::<SocketAddr>(),
        )
        .with_graceful_shutdown(shutdown_signal.cancelled_owned())
        .await
    });
    let transport = crate::app::inference::transport::provider_transport().unwrap();
    let client = transport.inner().unwrap();
    let body = json!({"model":WIRE_MODEL,"max_tokens":64,"stream":true,
        "messages":[{"role":"user","content":"Synthetic question"}]});
    let post = |suffix: &str, body: &Value, grant: &str| {
        client
            .post(format!("{base}/{suffix}"))
            .timeout(Duration::from_secs(8))
            .header("x-api-key", grant)
            .header("content-type", "application/json")
            .body(body.to_string())
    };
    // A missing attempt cannot silently downgrade an admitted Work to an
    // inline SQL trace, even with a valid domain lease and a signed grant.
    for endpoint in ["messages", "messages/count_tokens"] {
        assert_eq!(
            post(endpoint, &body, &stale).send().await.unwrap().status(),
            StatusCode::FORBIDDEN
        );
    }
    let send = |suffix: &str, body: &Value| post(suffix, body, &credential);
    let mut wrong = body.clone();
    wrong["model"] = json!("caller-selected-model");
    assert_eq!(
        send("messages", &wrong).send().await.unwrap().status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(generation_requests.load(Ordering::SeqCst), 0);
    let mut tools = body.clone();
    tools["tools"] = json!([{
        "name": crate::app::services::team_directory::WIRE_NAME,
        "input_schema": crate::app::services::team_directory::input_schema()
    }]);
    assert_eq!(
        send("messages", &tools).send().await.unwrap().status(),
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        send("messages/count_tokens", &tools)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::BAD_REQUEST
    );
    assert_eq!(generation_requests.load(Ordering::SeqCst), 0);
    assert_eq!(count_requests.load(Ordering::SeqCst), 0);

    // A worker can persist an unresolved effect after the SDK obtained its
    // gateway credential. Neither an estimate nor a generation may then start.
    let unresolved = json!({
        "driver_code":"claude_embedded", "request_run_id":run_id, "runtime_run_id":run_id,
        "status":"running", "data":{"format":"galaris.claude-effects/v1","effects":[{
            "operation_id":Uuid::new_v4(), "tool_call_id":"synthetic-call",
            "tool_name":"synthetic_write", "arguments":{}, "effect_policy":"non_idempotent",
            "status":"outcome_unknown"
        }]}
    });
    for (update, id) in [
        (
            "UPDATE work SET data=data||jsonb_build_object('_agent_run_checkpoint',$2::jsonb) WHERE id=$1",
            work_id,
        ),
        (
            "UPDATE work_attempts SET data=data||jsonb_build_object('agent_checkpoint',$2::jsonb) WHERE id=$1",
            attempt_id,
        ),
    ] {
        sqlx::query(update)
            .bind(id)
            .bind(&unresolved)
            .execute(&pool)
            .await
            .unwrap();
        for endpoint in ["messages/count_tokens", "messages"] {
            assert_eq!(
                send(endpoint, &body).send().await.unwrap().status(),
                StatusCode::FORBIDDEN,
            );
        }
        assert_eq!(generation_requests.load(Ordering::SeqCst), 0);
        assert_eq!(count_requests.load(Ordering::SeqCst), 0);
        sqlx::query(update)
            .bind(id)
            .bind(Value::Null)
            .execute(&pool)
            .await
            .unwrap();
    }

    for (kind, mime) in [("image", "image/png"), ("document", "application/pdf")] {
        let mut media = body.clone();
        media["messages"][0]["content"] = json!([
            {"type":"text","text":"Synthetic question"},
            {"type":kind,"source":{"type":"base64","media_type":mime,"data":"c3ludGhldGlj"}},
        ]);
        for endpoint in ["messages", "messages/count_tokens"] {
            assert_eq!(
                send(endpoint, &media).send().await.unwrap().status(),
                StatusCode::FORBIDDEN,
            );
        }
    }
    assert_eq!(generation_requests.load(Ordering::SeqCst), 0);
    assert_eq!(count_requests.load(Ordering::SeqCst), 0);
    let reservations: (i64, i64) = sqlx::query_as(
        "SELECT (SELECT count(*) FROM llm_calls WHERE agent_run_id = $1),
                (SELECT count(*) FROM llm_provider_permits WHERE provider_id = $2)",
    )
    .bind(run_id)
    .bind(provider_id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(reservations, (0, 0));

    let models = client
        .get(format!("{base}/models"))
        .timeout(Duration::from_secs(8))
        .header("x-api-key", &credential)
        .send()
        .await
        .unwrap();
    assert_eq!(models.status(), StatusCode::OK);
    let discovered: Value = serde_json::from_str(&models.text().await.unwrap()).unwrap();
    assert_eq!(discovered["first_id"], WIRE_MODEL);

    // Isolate the spend check while the full generation allowance is still available.
    sqlx::query("INSERT INTO llm_user_budgets (user_id, monthly_limit) VALUES ($1, 0)")
        .bind(requester)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        send("messages", &body).send().await.unwrap().status(),
        StatusCode::TOO_MANY_REQUESTS
    );
    assert_eq!(generation_requests.load(Ordering::SeqCst), 0);
    sqlx::query("DELETE FROM llm_user_budgets WHERE user_id=$1")
        .bind(requester)
        .execute(&pool)
        .await
        .unwrap();

    // A previous owner may retain the final permit after a server crash.
    // Releasing it must wake this request, without reusing a rotated credential.
    let mut reply = None;
    for rotate_key in [true, false] {
        let mut tx = pool.begin().await.unwrap();
        let other = model_admission::running_background_call(
            &mut tx, requester, model_id, provider_id, chrono::Utc::now(),
        ).await;
        tx.commit().await.unwrap();
        if rotate_key {
            // A retry can remain blocked even with two slots free. Preserve
            // them for higher priorities without reserving either one.
            let mut probe = pool.begin().await.unwrap();
            sqlx::query("UPDATE llm_providers SET max_concurrent_calls=3 WHERE id=$1")
                .bind(provider_id).execute(&mut *probe).await.unwrap();
            for (priority, blocked) in [(2, true), (1, false)] {
                assert_eq!(
                    model_admission::anthropic_still_saturated(
                        &mut probe, provider_id, model_id, priority, Some(requester),
                    ).await.unwrap(),
                    blocked,
                );
            }
            let held: Vec<Uuid> = sqlx::query_scalar(
                "SELECT call_id FROM llm_provider_permits WHERE provider_id=$1",
            )
            .bind(provider_id)
            .fetch_all(&mut *probe)
            .await
            .unwrap();
            assert_eq!(held, vec![other]);
            probe.rollback().await.unwrap();
        }
        let pending = send("messages", &body).send();
        tokio::pin!(pending);
        assert!(tokio::time::timeout(Duration::from_millis(350), pending.as_mut()).await.is_err());
        assert_eq!(generation_requests.load(Ordering::SeqCst), 0);

        let mut tx = pool.begin().await.unwrap();
        model_admission::release_permit(&mut tx, other).await.unwrap();
        assert!(!model_admission::anthropic_still_saturated(
            &mut tx, provider_id, model_id, 2, Some(requester),
        ).await.unwrap());
        sqlx::query("DELETE FROM llm_calls WHERE id = $1")
            .bind(other).execute(&mut *tx).await.unwrap();
        if rotate_key {
            sqlx::query("UPDATE llm_providers SET api_key=$1 WHERE id=$2")
                .bind(encryption.encrypt("synthetic-key-rotated-while-waiting"))
                .bind(provider_id).execute(&mut *tx).await.unwrap();
        }
        tx.commit().await.unwrap();
        let response = tokio::time::timeout(Duration::from_secs(5), pending)
            .await.expect("a committed release must wake the gateway before fallback").unwrap();
        if rotate_key {
            assert_eq!(response.status(), StatusCode::FORBIDDEN);
            assert_eq!(generation_requests.load(Ordering::SeqCst), 0);
            sqlx::query("UPDATE llm_providers SET api_key=$1 WHERE id=$2")
                .bind(encryption.encrypt(PROVIDER_KEY))
                .bind(provider_id).execute(&pool).await.unwrap();
        } else {
            reply = Some(response);
        }
    }
    let reply = reply.unwrap();
    assert_eq!(reply.status(), StatusCode::OK);
    let call_id: Uuid = reply.headers()["x-galaris-llm-call-id"]
        .to_str()
        .unwrap()
        .parse()
        .unwrap();
    let trace = reply.text().await.unwrap();
    assert!(trace.contains("Synthetic reply"));
    assert!(trace.ends_with("data: {\"type\":\"message_stop\"}\n\n"));
    let stored: (String, i32, i32, f64, String, Value) = sqlx::query_as(
        "SELECT status,input_tokens,output_tokens,cost,correlation_ref,usage FROM llm_calls
         WHERE id=$1 AND work_id=$2 AND work_attempt_id=$3 AND agent_run_id=$4 AND requester_user_id=$5",
    ).bind(call_id).bind(work_id).bind(attempt_id).bind(run_id).bind(requester)
        .fetch_one(&pool).await.unwrap();
    let mut answer = assert_private_trace(&pool, call_id, run_id, inference_attempt).await;
    let mut call_ids = vec![call_id];
    assert_eq!(stored.0, "completed");
    assert_eq!((stored.1, stored.2), (100, 30));
    assert!((stored.3 - 0.00029).abs() < 1e-10);
    assert_eq!(stored.4, format!("work:{work_id}:attempt:{attempt_id}"));
    assert_eq!(stored.5["_galaris_cost"]["source"], "pricing");
    assert_eq!(stored.5["token_quality"], "exact");
    assert_eq!(stored.5["cost_quality"], "estimated");
    let permits: i64 =
        sqlx::query_scalar("SELECT count(*) FROM llm_provider_permits WHERE call_id=$1")
            .bind(call_id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(permits, 0);
    if let Some(binary) = &official_cli {
        sqlx::query("UPDATE llms SET cost_per_input_token=0,cost_per_output_token=0 WHERE id=$1")
            .bind(model_id)
            .execute(&pool)
            .await
            .unwrap();
        let workspace = PathBuf::from(std::env::var_os("TMPDIR").expect("container scratch path"))
            .join(format!("claude-gateway-http-{sequence}"));
        DirBuilder::new().mode(0o700).create(&workspace).unwrap();
        let driver = ClaudeDriver::new(
            ClaudeConfig::new(
                binary.clone(),
                workspace.clone(),
                gateway_url.parse().unwrap(),
                WIRE_MODEL.into(),
                ClaudeGrant::new(run_id, model_id, credential.clone()),
            )
            .unwrap(),
        );
        store.heartbeat(&parent.lease).await.unwrap();
        let events = tokio::time::timeout(
            Duration::from_secs(30),
            driver.stream(request.clone()).collect::<Vec<_>>(),
        )
        .await;
        std::fs::remove_dir_all(&workspace).unwrap();
        let mut completed = None;
        for event in events.unwrap() {
            if let DriverEvent::Completed(result) = event.unwrap() {
                assert!(completed.replace(result).is_none());
            }
        }
        answer = completed.unwrap().text;
        assert_eq!(answer, "Synthetic reply");
        let zero_rate: (f64, Value, Uuid) = sqlx::query_as(
            "SELECT cost, usage, id FROM llm_calls WHERE agent_run_id=$1 AND id<>$2 AND status='completed'",
        ).bind(run_id).bind(call_id).fetch_one(&pool).await.unwrap();
        assert_eq!(zero_rate.0, 0.0);
        assert_eq!(zero_rate.1["_galaris_cost"]["source"], "pricing");
        assert_eq!(zero_rate.1["token_quality"], "exact");
        assert_eq!(zero_rate.1["cost_quality"], "estimated");
        assert_eq!(
            assert_private_trace(&pool, zero_rate.2, run_id, inference_attempt).await,
            answer
        );
        call_ids.push(zero_rate.2);
    }
    assert_eq!(
        send("messages", &body).send().await.unwrap().status(),
        StatusCode::TOO_MANY_REQUESTS
    );

    sqlx::query(
        "INSERT INTO llm_user_budgets (user_id, monthly_limit) VALUES ($1, 0)
         ON CONFLICT (user_id) DO UPDATE SET monthly_limit = EXCLUDED.monthly_limit",
    )
    .bind(requester)
    .execute(&pool)
    .await
    .unwrap();
    let initial_counts = count_requests.load(Ordering::SeqCst);
    let count = send("messages/count_tokens", &body).send().await.unwrap();
    assert_eq!(count.status(), StatusCode::OK);
    let counted: Value = serde_json::from_str(&count.text().await.unwrap()).unwrap();
    assert_eq!(counted, json!({"input_tokens":113}));
    assert_eq!(count_requests.load(Ordering::SeqCst), initial_counts + 1);
    let generation_calls: i64 =
        sqlx::query_scalar("SELECT count(*) FROM llm_calls WHERE agent_run_id = $1")
            .bind(run_id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(generation_calls, i64::from(request_limit));
    sqlx::query("UPDATE work SET cancel_requested=TRUE WHERE id=$1")
        .bind(work_id)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        send("messages/count_tokens", &body)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(count_requests.load(Ordering::SeqCst), initial_counts + 1);
    sqlx::query("UPDATE work SET cancel_requested=FALSE WHERE id=$1")
        .bind(work_id)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("DELETE FROM llm_user_budgets WHERE user_id=$1")
        .bind(requester)
        .execute(&pool)
        .await
        .unwrap();

    // A different invocation with the same run and admission window cannot
    // appropriate these physical receipts. Re-reading costs sends no request.
    for attempt in [None, Some(Uuid::new_v4())] {
        let foreign = EmbeddedReceiptScope::new(&request, agent_id, admitted_at, attempt);
        let mut unrelated = AIResult::new(&request);
        assert!(matches!(
            foreign.account(&pool, &mut unrelated).await,
            Err(InferenceError::Protocol(_))
        ));
        assert!(!unrelated.metadata.contains_key("llm_call_ids"));
    }
    let mut outcome = AIResult::new(&request);
    let scope = EmbeddedReceiptScope::new(&request, agent_id, admitted_at, Some(inference_attempt));
    scope.account(&pool, &mut outcome).await.unwrap();
    assert_eq!(outcome.metadata["llm_call_ids"], json!(call_ids));
    assert!((outcome.cost - stored.3).abs() < 1e-10);
    outcome.result = answer;
    store.finish(&parent.lease, &outcome, false).await.unwrap();
    let snapshot = store.read(inference_id).await.unwrap();
    let result = snapshot.attempts[0].result.as_ref().unwrap();
    assert_eq!(result["metadata"]["llm_call_ids"], json!(call_ids));
    assert_eq!(result["result"], outcome.result);

    // The Work lease remains active, but the bound attempt is now terminal.
    assert_eq!(
        send("messages/count_tokens", &body)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(count_requests.load(Ordering::SeqCst), initial_counts + 1);

    deep_pause::qualify(
        &pool,
        client,
        &base,
        &encryption,
        requester,
        &claim,
        &generation_requests,
        &count_requests,
    )
    .await;
    if let Some(binary) = &official_cli {
        deep_pause::qualify_ask(
            &pool,
            client,
            &base,
            &gateway_url,
            &encryption,
            requester,
            &claim,
            binary.clone(),
            &generation_requests,
            &count_requests,
        )
        .await;
    }

    assert_eq!(
        generation_requests.load(Ordering::SeqCst),
        request_limit as usize + usize::from(official_cli.is_some())
    );
    shutdown.cancel();
    tokio::time::timeout(Duration::from_secs(8), server)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    provider_server.abort();
    let mut cleanup = pool.begin().await.unwrap();
    sqlx::query("DELETE FROM llm_calls WHERE agent_run_id=$1")
        .bind(run_id)
        .execute(&mut *cleanup)
        .await
        .unwrap();
    for query in [
        "DELETE FROM llm_execution_states WHERE inference_id=$1",
        "DELETE FROM llm_inference_attempts WHERE inference_id=$1",
        "DELETE FROM llm_inferences WHERE id=$1",
    ] {
        sqlx::query(query)
            .bind(inference_id)
            .execute(&mut *cleanup)
            .await
            .unwrap();
    }
    sqlx::query("DELETE FROM work WHERE id=$1")
        .bind(work_id)
        .execute(&mut *cleanup)
        .await
        .unwrap();
    sqlx::query("DELETE FROM agents WHERE id=$1")
        .bind(agent_id)
        .execute(&mut *cleanup)
        .await
        .unwrap();
    sqlx::query("DELETE FROM llm_providers WHERE id=$1")
        .bind(provider_id)
        .execute(&mut *cleanup)
        .await
        .unwrap();
    sqlx::query("DELETE FROM users WHERE id=$1")
        .bind(requester)
        .execute(&mut *cleanup)
        .await
        .unwrap();
    sqlx::query("DELETE FROM titles WHERE id=$1")
        .bind(title)
        .execute(&mut *cleanup)
        .await
        .unwrap();
    cleanup.commit().await.unwrap();
    files::cleanup_test_run(inference_id);
}
