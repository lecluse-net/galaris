//! Exercise the real Chat effect journal, the Work scheduler and the pinned
//! Claude client. Only the two external model providers are synthetic.
use super::*;
use std::net::SocketAddr;

const MODEL_WORK: &str = "synthetic-resume-worker";
const OBJECTIVE: &str = "Describe one synthetic seashell.";
const RESULT: &str = "The synthetic seashell is striped.";

#[derive(Default)]
struct Fixture {
    target: Mutex<Option<Uuid>>,
    receipts: Mutex<Vec<Value>>,
    executions: AtomicUsize,
    available: std::sync::atomic::AtomicBool,
}

#[tokio::test]
#[ignore = "requires synchronized disposable PostgreSQL and the pinned Claude Agent executable"]
async fn postgres_chat_http_work_resume_survives_restart_without_duplicate_attempts() {
    crate::core::tls::install_default();
    let pool = PgPoolOptions::new()
        .max_connections(12)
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
    let fixture = Arc::new(Fixture::default());
    let upstream = Router::new()
        .route("/v1/chat/completions", post(chat))
        .route("/v1/messages", post(execute))
        .route(
            "/v1/messages/count_tokens",
            post(|| async { Json(json!({"input_tokens":11})) }),
        )
        .with_state(fixture.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/v1", listener.local_addr().unwrap());
    let upstream = tokio::spawn(async move { axum::serve(listener, upstream).await.unwrap() });
    let master = std::env::var("ENCRYPTION_MASTER_KEY")
        .unwrap_or_else(|_| "synthetic legacy master passphrase 01".to_owned());
    let key = Arc::new(Encryption::from_master_key(Some(&master), false).unwrap());
    let source = Source::seed(&pool, &url).await;
    let provider = configure(&pool, &source, &url, &key).await;
    let sender = token(
        source.requester,
        source.role,
        "requester",
        source.room,
        &params::auth_key(&pool, &key).await.unwrap(),
    );
    let shutdown = CancellationToken::new();
    let state = AppState {
        pool: pool.clone(),
        secure_cookies: false,
        encryption: Some(key.clone()),
        shutdown: shutdown.clone(),
    };
    crate::signal_integration::test_work_listener(state.clone()).await;
    let app = crate::chat_fixture::messages()
        .merge(crate::app::conversation::execution_port::work::native_router::routes())
        .merge(crate::app::inference::embedded_anthropic::routes())
        .with_state(state);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:8000")
        .await
        .unwrap();
    let server = tokio::spawn(async move {
        axum::serve(
            listener,
            app.into_make_service_with_connect_info::<SocketAddr>(),
        )
        .await
        .unwrap()
    });
    let transport = provider_transport().unwrap();
    let api = Client {
        http: transport.inner().unwrap(),
        sender: &sender,
        db: &pool,
        fixture: &fixture,
        chat: format!(
            "http://127.0.0.1:8000/api/chat/rooms/{}/messages",
            source.room
        ),
    };
    let standby = CancellationToken::new();
    let work_worker = tokio::spawn(native_text::serve(
        pool.clone(),
        Some(key.clone()),
        standby.clone(),
    ));
    let work = api.create(source.agent).await;
    api.post(work, "run").await;
    let failure = api.terminal(work).await;
    assert_eq!(failure["status"], "ERROR", "{failure}");
    let archived = api.create(source.agent).await;
    api.post(archived, "run").await;
    assert_eq!(api.terminal(archived).await["status"], "ERROR");
    let failed_calls = fixture.executions.load(Ordering::SeqCst);
    assert!(failed_calls > 0);
    standby.cancel();
    work_worker.await.unwrap();
    // Same failure, but this historical attempt also carries a checkpoint
    // from a different driver. A fresh Chat request must leave it intact.
    let checkpoint = json!({"driver_code":"internal","runtime_run_id":"synthetic-legacy-run",
        "status":"interrupted","data":{"effects":[]}});
    let archived_attempt: Value = sqlx::query_scalar(
        "UPDATE work_attempts AS a SET data=data||jsonb_build_object('agent_checkpoint',$2::jsonb)
         WHERE work_id=$1 AND status='ERROR' AND data#>>'{native_text,claim,driver}'='claude_embedded'
         RETURNING to_jsonb(a)",
    )
    .bind(archived)
    .bind(checkpoint)
    .fetch_one(&pool)
    .await
    .unwrap();
    let original = sqlx::query_scalar::<_,Value>(
        "SELECT to_jsonb(a) FROM work_attempts a WHERE a.work_id=$1 AND a.status='ERROR' AND a.finished_at IS NOT NULL")
        .bind(work).fetch_one(&pool).await.unwrap();
    let chat_worker = tokio::spawn(worker::serve(
        pool.clone(),
        Some(key.clone()),
        shutdown.clone(),
    ));
    api.resume(archived, "retried", "TERMINAL").await;
    let untouched = sqlx::query_scalar::<_, Value>(
        "SELECT to_jsonb(a) FROM work_attempts a JOIN work w ON w.id=a.work_id
         WHERE w.id=$1 AND w.status='ERROR' AND NOT (w.data ? 'native_retry')
         AND a.attempt_number=w.attempt_count",
    )
    .bind(archived)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(untouched, archived_attempt);
    // A changed harness can take a new submission, never the old execution.
    assign_external_executor(&pool, source.agent, &url).await;
    let fresh = api
        .http
        .post(format!("{BASE}/{work}/retry"))
        .bearer_auth(&sender)
        .header(CONTENT_TYPE, "application/json")
        .body(json!({"expected_revision":failure["revision"]}).to_string())
        .send()
        .await
        .unwrap();
    assert_eq!(fresh.status(), StatusCode::OK);
    let fresh: Value = serde_json::from_str(&fresh.text().await.unwrap()).unwrap();
    assert_ne!(fresh["id"], json!(work));
    assert_eq!(fresh["status"], "CREATE");
    let failure = api.terminal(work).await;
    assert_eq!(failure["status"], "ERROR");
    sqlx::query(
        "DELETE FROM agent_harnesses WHERE agent_id=$1 AND provider_code='openai_messages'",
    )
    .bind(source.agent)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query("UPDATE agents SET agent_driver='internal',work_harness_id=NULL WHERE id=$1")
        .bind(source.agent)
        .execute(&pool)
        .await
        .unwrap();
    // The operator's default role still has WORK_EDIT, but the selected
    // role is revoked between accepting the retry and starting the worker.
    let temporary: i32 = sqlx::query_scalar("INSERT INTO roles(code) VALUES($1) RETURNING id")
        .bind(format!("retry-{}", source.room.simple()))
        .fetch_one(&pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO role_privileges(role_id,privilege_id) SELECT $1,id FROM privileges WHERE code='WORK_EDIT'")
        .bind(temporary).execute(&pool).await.unwrap();
    sqlx::query("INSERT INTO assignments(user_id,role_id,is_default) VALUES($1,$2,false)")
        .bind(source.requester)
        .bind(temporary)
        .execute(&pool)
        .await
        .unwrap();
    let alternate = token(
        source.requester,
        temporary,
        "requester",
        source.room,
        &params::auth_key(&pool, &key).await.unwrap(),
    );
    let queued = api
        .http
        .post(format!("{BASE}/{work}/retry"))
        .bearer_auth(alternate)
        .header(CONTENT_TYPE, "application/json")
        .body(json!({"expected_revision":failure["revision"]}).to_string())
        .send()
        .await
        .unwrap();
    assert_eq!(queued.status(), StatusCode::OK);
    sqlx::query("DELETE FROM assignments WHERE user_id=$1 AND role_id=$2")
        .bind(source.requester)
        .bind(temporary)
        .execute(&pool)
        .await
        .unwrap();
    let restart = CancellationToken::new();
    let reservation = tokio::spawn(native_text::serve(
        pool.clone(),
        Some(key.clone()),
        restart.clone(),
    ));
    assert_eq!(api.terminal(work).await["status"], "ERROR");
    restart.cancel();
    reservation.await.unwrap();
    assert_eq!(fixture.executions.load(Ordering::SeqCst), failed_calls);
    // Repeat the request with a fresh observed revision while the scheduler
    // is offline. At most one durable ticket may be created.
    api.resume(work, "retried", "QUEUED").await;
    api.post(work, "pause").await;
    api.resume(work, "resumed", "QUEUED").await;
    let ticket = sqlx::query_as::<_,(Value,i32)>(
        "SELECT data->'native_retry',attempt_count FROM work WHERE id=$1 AND status='DISPATCH' AND NOT paused AND lease_token IS NULL")
        .bind(work).fetch_one(&pool).await.unwrap();
    assert_eq!(ticket.0["previous_attempt"], original["id"]);
    assert_eq!(ticket.1, 2);
    assert_eq!(fixture.executions.load(Ordering::SeqCst), failed_calls);
    fixture.available.store(true, Ordering::SeqCst);
    let worker = tokio::spawn(native_text::serve(
        pool.clone(),
        Some(key),
        shutdown.clone(),
    ));
    let success = api.terminal(work).await;
    assert!(crate::app::signals::online());
    assert_eq!(success["status"], "SUCCESS", "{success}");
    assert_eq!(success["execution_result"]["result"], RESULT);
    let attempts = sqlx::query_scalar::<_, Value>(
        "SELECT to_jsonb(a) FROM work_attempts a WHERE a.work_id=$1 ORDER BY a.attempt_number",
    )
    .bind(work)
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(attempts.len(), 3);
    assert_eq!(attempts[1], original);
    assert_eq!(attempts[2]["status"], "SUCCESS");
    assert_eq!(attempts[2]["data"]["native_retry_of"], original["id"]);
    assert_eq!(
        attempts[2]["data"]["native_text"]["claim"]["run_id"],
        original["data"]["native_text"]["claim"]["run_id"]
    );
    assert_eq!(fixture.executions.load(Ordering::SeqCst), failed_calls + 1);

    api.resume(work, "retried", "TERMINAL").await;
    let successors: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM work WHERE data->>'retry_of'=$1::uuid::text",
    ).bind(work).fetch_one(&pool).await.unwrap();
    assert_eq!(successors, 2);
    // An automatic hold cannot be bypassed by a manual resume.
    let waiting = Uuid::new_v4();
    sqlx::query(r#"INSERT INTO work(id,agent_id,requester_user_id,label,ai,status,revision,cost,data,lease_owner,paused)
        VALUES($1,$2,$3,'Synthetic clarification',false,'CREATE',1,0,'{"pause_reasons":["clarify"]}','rust-task-text',true)"#)
        .bind(waiting).bind(source.agent).bind(source.requester).execute(&pool).await.unwrap();
    api.resume(waiting, "unchanged", "WAITING").await;
    assert!(
        sqlx::query_scalar::<_, bool>(
            "SELECT paused AND revision=1 AND attempt_count=0 FROM work WHERE id=$1"
        )
        .bind(waiting)
        .fetch_one(&pool)
        .await
        .unwrap()
    );
    shutdown.cancel();
    worker.await.unwrap();
    chat_worker.await.unwrap();
    server.abort();
    upstream.abort();
    sqlx::query("UPDATE llm_providers SET catalog_code=NULL WHERE id=$1")
        .bind(provider)
        .execute(&pool)
        .await
        .unwrap();
}

async fn configure(pool: &PgPool, source: &Source, url: &str, key: &Encryption) -> i32 {
    let mut tx = pool.begin().await.unwrap();
    sqlx::query("UPDATE agents SET user_id=$2 WHERE id=$1")
        .bind(source.agent)
        .bind(source.requester)
        .execute(&mut *tx)
        .await
        .unwrap();
    sqlx::query("INSERT INTO role_privileges(role_id,privilege_id) SELECT $1,id FROM privileges WHERE code='WORK_EDIT'")
        .bind(source.role).execute(&mut *tx).await.unwrap();
    sqlx::query("INSERT INTO services(code,label,description,connection_schema) VALUES('work','Work','','{}') ON CONFLICT(code) DO NOTHING")
        .execute(&mut *tx).await.unwrap();
    sqlx::query("INSERT INTO connections(service_id,agent_id,active) SELECT id,$1,true FROM services WHERE code='work'")
        .bind(source.agent).execute(&mut *tx).await.unwrap();
    let provider: i32 = sqlx::query_scalar(
        "INSERT INTO llm_providers(name,catalog_code,base_url,api_key,max_concurrent_calls) VALUES($1,'anthropic-api',$2,$3,1) RETURNING id")
        .bind(format!("Synthetic retry {}",source.room)).bind(url).bind(key.encrypt("synthetic-resume-provider"))
        .fetch_one(&mut *tx).await.unwrap();
    let model:i32=sqlx::query_scalar("INSERT INTO llms(llm_provider_id,code,llm_name,label,cost_per_input_token,cost_per_output_token)
        VALUES($1,$2,$3,'Synthetic retry worker',2,3) RETURNING id")
        .bind(provider).bind(format!("resume-work-{}",source.room.simple())).bind(MODEL_WORK)
        .fetch_one(&mut *tx).await.unwrap();
    sqlx::query("UPDATE llm_profiles p SET text_low_llm_id=text_standard_llm_id,text_high_llm_id=$2 FROM agents a WHERE a.id=$1 AND a.profile_id=p.id")
        .bind(source.agent).bind(model).execute(&mut *tx).await.unwrap();
    tx.commit().await.unwrap();
    provider
}

struct Client<'a> {
    db: &'a PgPool,
    http: &'a reqwest::Client,
    sender: &'a str,
    fixture: &'a Fixture,
    chat: String,
}
const BASE: &str = "http://127.0.0.1:8000/api/work";

impl Client<'_> {
    async fn create(&self, agent: i32) -> Uuid {
        let response = self.http.post(BASE).bearer_auth(self.sender)
            .header(CONTENT_TYPE,"application/json").header("X-Editorial-Profile-Version","1")
            .body(json!({"agent_id":agent,"objective":format!("<p>{OBJECTIVE}</p>"),"label":"Synthetic retry",
                "forced_route":"EXEC","forced_effort":"high"}).to_string()).send().await.unwrap();
        let status = response.status();
        let body: Value = response.json().await.unwrap();
        assert_eq!(status, StatusCode::CREATED, "{body}");
        serde_json::from_value(body["id"].clone()).unwrap()
    }
    async fn post(&self, id: Uuid, action: &str) {
        let response = self
            .http
            .post(format!("{BASE}/{id}/{action}"))
            .bearer_auth(self.sender)
            .send()
            .await
            .unwrap();
        assert_eq!(
            response.status(),
            StatusCode::OK,
            "{}",
            response.text().await.unwrap()
        );
    }
    async fn terminal(&self, id: Uuid) -> Value {
        tokio::time::timeout(Duration::from_secs(30), async {
            loop {
                let body: Value = self
                    .http
                    .get(format!("{BASE}/{id}/full"))
                    .bearer_auth(self.sender)
                    .send()
                    .await
                    .unwrap()
                    .error_for_status()
                    .unwrap()
                    .json()
                    .await
                    .unwrap();
                if matches!(body["status"].as_str(), Some("SUCCESS" | "ERROR")) {
                    break body;
                }
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        })
        .await
        .expect("Work did not settle")
    }
    async fn resume(&self, id: Uuid, action: &str, state: &str) {
        *self.fixture.target.lock().unwrap() = Some(id);
        self.fixture.receipts.lock().unwrap().clear();
        let request = json!({"client_message_id":Uuid::new_v4(),"text":format!("Resume galaris://work/{id} and verify the outcome."),"text_format":"composer","expected_deep":false,"language":"en"});
        let (status, response) = send(self.http, &self.chat, self.sender, &request).await;
        assert_eq!(status, StatusCode::CREATED, "{response}");
        let input: Uuid = serde_json::from_value(response["id"].clone()).unwrap();
        let round=tokio::time::timeout(Duration::from_secs(20),async {
            loop {
                if let Some(status)=sqlx::query_scalar::<_,String>("SELECT r.status::text FROM conversation_rounds r
                    JOIN conversation_round_messages i ON i.round_id=r.id AND i.role='input'
                    WHERE i.message_id=$1 AND (r.delivery_state='DELIVERED' OR r.status IN ('FAILED','CANCELLED'))")
                    .bind(input).fetch_optional(self.db).await.unwrap(){ break status }
                tokio::time::sleep(Duration::from_millis(80)).await;
            }
        }).await.expect("Chat did not settle");
        let received = self.fixture.receipts.lock().unwrap();
        assert_eq!(round, "SUCCEEDED", "{received:?}");
        assert_eq!(received.len(), 2, "{received:?}");
        assert_eq!(received[0]["action"], action, "{received:?}");
        assert_eq!(received[0]["operational_state"], state);
        if action == "unchanged" {
            assert!(
                received[0]["reason"]
                    .as_str()
                    .is_some_and(|s| !s.is_empty())
            );
        }
        assert_eq!(received[1]["action"], "unchanged");
        assert_eq!(received[1]["revision"], received[0]["revision"]);
        assert!(
            received[1]["reason"]
                .as_str()
                .is_some_and(|s| !s.is_empty())
        );
    }
}

async fn chat(
    State(fixture): State<Arc<Fixture>>,
    Json(request): Json<Value>,
) -> impl IntoResponse {
    assert_eq!(request["model"], MODEL);
    let id = fixture.target.lock().unwrap().unwrap();
    let last = request["messages"].as_array().unwrap().last().unwrap();
    let call = last["tool_call_id"].as_str().unwrap_or_default();
    if matches!(call, "resume" | "again") {
        let text = last["content"].as_str().unwrap();
        let receipt = serde_json::from_str::<Value>(text).unwrap_or_else(|_| json!(text));
        fixture.receipts.lock().unwrap().push(receipt);
    }
    let (delta, reason) = if call == "again" {
        (
            json!({"role":"assistant","content":"The synthetic Work state has been checked."}),
            "stop",
        )
    } else {
        let (tool, call_id) = match call {
            "" => ("work_get", "read"),
            "read" => ("work_resume", "resume"),
            "resume" => ("work_get", "check"),
            "check" => ("work_resume", "again"),
            _ => panic!("Unexpected Chat callback {call}"),
        };
        assert!(
            request["tools"]
                .as_array()
                .unwrap()
                .iter()
                .any(|d| d["function"]["name"] == tool)
        );
        (
            json!({"role":"assistant","tool_calls":[{"index":0,"id":call_id,"type":"function",
            "function":{"name":tool,"arguments":json!({"work_id":format!("galaris://work/{id}")}).to_string()}}]}),
            "tool_calls",
        )
    };
    let chunk = json!({"id":"chat_resume","object":"chat.completion.chunk","created":1,
        "model":MODEL,"choices":[{"index":0,"delta":delta,"finish_reason":null}]});
    let end = json!({"id":"chat_resume","object":"chat.completion.chunk","created":1,
        "model":MODEL,"choices":[{"index":0,"delta":{},"finish_reason":reason}],
        "usage":{"prompt_tokens":7,"completion_tokens":3,"total_tokens":10}});
    (
        [(CONTENT_TYPE, "text/event-stream")],
        format!("data: {chunk}\n\ndata: {end}\n\ndata: [DONE]\n\n"),
    )
}

async fn execute(
    State(fixture): State<Arc<Fixture>>,
    Json(request): Json<Value>,
) -> impl IntoResponse {
    assert_eq!(request["model"], MODEL_WORK);
    assert!(request["messages"].to_string().contains(OBJECTIVE));
    let attempt = fixture.executions.fetch_add(1, Ordering::SeqCst);
    // The pinned client may continue a truncated answer on its own. Keep
    // truncating until the first Work attempt has actually settled.
    let (text, reason) = if fixture.available.load(Ordering::SeqCst) {
        (RESULT, "end_turn")
    } else {
        ("An incomplete report", "max_tokens")
    };
    crate::app::inference::embedded_anthropic::fixture::message(
        MODEL_WORK,
        attempt as u64,
        json!({"type":"text","text":""}),
        json!({"type":"text_delta","text":text}),
        reason,
        (11, 4),
    )
}
