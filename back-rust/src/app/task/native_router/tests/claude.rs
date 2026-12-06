use std::net::SocketAddr;

use crate::app::llm::embedded_anthropic;

use super::*;

const MODEL: &str = "fixture-native-claude-task";
const PROMPT: &str = "Summarize the synthetic report.";
const ANSWER: &str = "The synthetic report is complete.";
const SECRET: &str = "synthetic-claude-task-provider-key";

#[tokio::test]
#[ignore = "requires synchronized disposable PostgreSQL and the pinned Claude Agent executable"]
async fn postgres_task_official_claude_runs_through_the_native_http_worker() {
    for effort in ["standard", "high"] {
        run_forced_claude_task(effort).await;
    }
}

async fn run_forced_claude_task(effort: &str) {
    let pool = PgPoolOptions::new()
        .max_connections(8)
        .connect(&std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL").unwrap())
        .await
        .unwrap();
    assert_eq!(
        sqlx::query_scalar::<_, String>("SELECT current_database()")
            .fetch_one(&pool)
            .await
            .unwrap(),
        "rust_test",
    );
    let master = std::env::var("ENCRYPTION_MASTER_KEY")
        .unwrap_or_else(|_| "synthetic legacy master passphrase 01".to_owned());
    let encryption = Arc::new(Encryption::from_master_key(Some(&master), false).unwrap());
    let calls = Arc::new(AtomicUsize::new(0));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let upstream_url = format!("http://{}/v1", listener.local_addr().unwrap());
    let upstream = Router::new()
        .route("/v1/messages", post(anthropic_message))
        .route(
            "/v1/messages/count_tokens",
            post(|| async { Json(json!({"input_tokens":11})) }),
        )
        .with_state(calls.clone());
    let upstream = tokio::spawn(async move { axum::serve(listener, upstream).await.unwrap() });

    let fixture = Uuid::new_v4().simple().to_string();
    let (owner, email) = user(&pool, &format!("claude-task-{fixture}"), "en").await;
    let role = role(&pool, &format!("claude-task-{fixture}")).await;
    let mut tx = pool.begin().await.unwrap();
    sqlx::query("INSERT INTO public.role_privileges (role_id,privilege_id) SELECT $1,id FROM public.privileges WHERE code='TASK_EDIT'")
        .bind(role)
        .execute(&mut *tx)
        .await
        .unwrap();
    sqlx::query("INSERT INTO public.assignments (user_id,role_id,is_default) VALUES($1,$2,true)")
        .bind(owner)
        .bind(role)
        .execute(&mut *tx)
        .await
        .unwrap();
    let provider: i32 = sqlx::query_scalar(
        "INSERT INTO public.llm_providers(name,catalog_code,base_url,api_key,max_concurrent_calls)
         VALUES($1,'anthropic-api',$2,$3,1) RETURNING id",
    )
    .bind(format!("Synthetic Task Claude {fixture}"))
    .bind(upstream_url)
    .bind(encryption.encrypt(SECRET))
    .fetch_one(&mut *tx)
    .await
    .unwrap();
    let llm: i32 = sqlx::query_scalar(
        "INSERT INTO public.llms(llm_provider_id,code,llm_name,label,cost_per_input_token,cost_per_output_token)
         VALUES($1,$2,$3,'Synthetic Task Claude',2,3) RETURNING id",
    )
    .bind(provider)
    .bind(format!("claude-task-model-{fixture}"))
    .bind(MODEL)
    .fetch_one(&mut *tx)
    .await
    .unwrap();
    let profile: i32 = sqlx::query_scalar(
        "INSERT INTO public.llm_profiles
           (code,label,created_at,updated_at,text_standard_llm_id,text_high_llm_id)
         VALUES($1,'Synthetic Task Claude',now(),now(),
                CASE WHEN $3 THEN NULL ELSE $2 END,CASE WHEN $3 THEN $2 ELSE NULL END)
         RETURNING id",
    )
    .bind(format!("claude-task-profile-{fixture}"))
    .bind(llm)
    .bind(effort == "high")
    .fetch_one(&mut *tx)
    .await
    .unwrap();
    let title: i32 = sqlx::query_scalar(
        "INSERT INTO public.titles(label,gender) VALUES('Synthetic Task Claude','F') RETURNING id",
    )
    .fetch_one(&mut *tx)
    .await
    .unwrap();
    let agent: i32 = sqlx::query_scalar(
        "INSERT INTO public.agents(code,user_id,title_id,first_name,last_name,agent_driver,profile_id)
         VALUES($1,$2,$3,'Synthetic','Claude','claude_embedded',$4) RETURNING id",
    )
    .bind(format!("claude-task-agent-{fixture}"))
    .bind(owner)
    .bind(title)
    .bind(profile)
    .fetch_one(&mut *tx)
    .await
    .unwrap();
    tx.commit().await.unwrap();

    let shutdown = CancellationToken::new();
    let signing_key = params::auth_key(&pool, &encryption).await.unwrap();
    let bearer = token(owner, &email, role, &signing_key);
    let state = AppState {
        pool: pool.clone(),
        secure_cookies: false,
        encryption: Some(encryption.clone()),
        shutdown: shutdown.clone(),
    };
    let server = routes()
        .merge(embedded_anthropic::routes())
        .with_state(state);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:8000")
        .await
        .unwrap();
    let server = tokio::spawn(async move {
        axum::serve(
            listener,
            server.into_make_service_with_connect_info::<SocketAddr>(),
        )
        .await
        .unwrap();
    });
    let transport = provider_transport().unwrap();
    let client = transport.inner().unwrap();
    let base = "http://127.0.0.1:8000/api/tasks";
    let draft = client
        .post(base)
        .bearer_auth(&bearer)
        .header(CONTENT_TYPE, "application/json")
        .header("X-Editorial-Profile-Version", "1")
        .body(
            json!({"label":"Synthetic Claude task", "objective":format!("<p>{PROMPT}</p>"),
            "agent_id":agent,"forced_route":"EXEC","forced_effort":effort})
            .to_string(),
        )
        .send()
        .await
        .unwrap();
    let status = draft.status();
    let draft = draft.text().await.unwrap();
    assert_eq!(status, StatusCode::CREATED, "{draft}");
    let draft: Value = serde_json::from_str(&draft).unwrap();
    let task: Uuid = serde_json::from_value(draft["id"].clone()).unwrap();
    for _ in 0..2 {
        let run = client
            .post(format!("{base}/{task}/run"))
            .bearer_auth(&bearer)
            .send()
            .await
            .unwrap();
        assert_eq!(
            run.status(),
            StatusCode::OK,
            "{}",
            run.text().await.unwrap()
        );
    }
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    let task_worker = tokio::spawn(native_text::serve(
        pool.clone(),
        Some(encryption),
        shutdown.clone(),
    ));
    let outcome = tokio::time::timeout(Duration::from_secs(30), async {
        loop {
            let response = client
                .get(format!("{base}/{task}/full"))
                .bearer_auth(&bearer)
                .send()
                .await
                .unwrap();
            let status = response.status();
            let body = response.text().await.unwrap();
            assert_eq!(status, StatusCode::OK, "{body}");
            let task: Value = serde_json::from_str(&body).unwrap();
            if matches!(task["status"].as_str(), Some("SUCCESS" | "ERROR")) {
                break task;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    })
    .await;
    shutdown.cancel();
    task_worker.await.unwrap();
    server.abort();
    upstream.abort();
    let _ = server.await;
    let _ = upstream.await;
    sqlx::query("UPDATE public.llm_providers SET catalog_code=NULL WHERE id=$1")
        .bind(provider)
        .execute(&pool)
        .await
        .unwrap();

    let outcome = outcome.expect("the worker should settle the Task");
    assert_eq!(outcome["status"], "SUCCESS", "{outcome}");
    assert_eq!(outcome["effort"], effort);
    assert_eq!(outcome["execution_result"]["result"], ANSWER);
    assert_eq!(
        outcome["execution_result"]["metadata"]["model_fallback_used"],
        false
    );
    assert!((outcome["cost"].as_f64().unwrap() - 0.000034).abs() < 1e-10);
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    let results: Vec<sqlx::types::Json<Value>> = sqlx::query_scalar(
        "SELECT a.result FROM public.llm_inferences i
         JOIN public.llm_inference_attempts a ON a.inference_id=i.id
         WHERE i.authority->>'source_kind'='task' AND i.authority->>'source_id'=$1
           AND a.status='completed' AND a.final_sequence IS NOT NULL",
    )
    .bind(task.to_string())
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(results.len(), 1);
    let result = &results[0].0;
    assert_eq!(result["result"], ANSWER);
    assert_eq!(result["usage"]["requests"], 1);
    let receipts: Vec<(bool, i32, i32)> = sqlx::query_as(
        "SELECT COALESCE(c.task_attempt_id=a.id AND c.agent_run_id::text=a.data#>>'{agent_run,request_run_id}'
                 AND c.agent_id=$2 AND c.llm_id=$3 AND c.status='completed'
                 AND c.purpose='agent.exec' AND c.inference_attempt_id IS NULL
                 AND a.phase='DISPATCH' AND a.attempt_number=2
                 AND a.data#>>'{agent_run,executor_profile_effort}'=$4,false),
                c.input_tokens,c.output_tokens
         FROM public.llm_calls c JOIN public.task_attempts a ON a.id=c.task_attempt_id
           AND a.task_id=c.task_id WHERE c.task_id=$1",
    )
    .bind(task)
    .bind(agent)
    .bind(llm)
    .bind(effort)
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(receipts, [(true, 11, 4)]);
    assert!(sqlx::query_scalar::<_, bool>(
        "SELECT EXISTS (SELECT FROM public.llm_call_events e JOIN public.llm_calls c ON c.id=e.call_id
         WHERE c.task_id=$1 AND e.payload->>'kind'='message' AND e.payload#>>'{message,content}'=$2)",
    )
    .bind(task)
    .bind(ANSWER)
    .fetch_one(&pool)
    .await
    .unwrap());
}

async fn anthropic_message(
    State(calls): State<Arc<AtomicUsize>>,
    headers: HeaderMap,
    Json(request): Json<Value>,
) -> impl IntoResponse {
    assert_eq!(headers.get("x-api-key").unwrap(), SECRET);
    assert_eq!(request["model"], MODEL);
    assert_eq!(request["stream"], true);
    assert!(request["messages"].to_string().contains(PROMPT));
    assert!(request["tools"].as_array().is_none_or(Vec::is_empty));
    calls.fetch_add(1, Ordering::SeqCst);
    let events = [
        json!({"type":"message_start","message":{"type":"message","id":"msg_task_fixture","role":"assistant",
            "model":MODEL,"content":[],"stop_reason":null,"stop_sequence":null,
            "usage":{"input_tokens":11,"output_tokens":0}}}),
        json!({"type":"content_block_start","index":0,"content_block":{"type":"text","text":""}}),
        json!({"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":ANSWER}}),
        json!({"type":"content_block_stop","index":0}),
        json!({"type":"message_delta","delta":{"stop_reason":"end_turn","stop_sequence":null},"usage":{"output_tokens":4}}),
        json!({"type":"message_stop"}),
    ];
    let body: String = events
        .iter()
        .map(|event| {
            format!(
                "event: {}\ndata: {event}\n\n",
                event["type"].as_str().unwrap()
            )
        })
        .collect();
    ([(CONTENT_TYPE, "text/event-stream")], body)
}
