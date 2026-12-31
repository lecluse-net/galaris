use std::sync::Mutex;

use axum::http::StatusCode;
use jsonwebtoken::{EncodingKey, Header, encode};
use tokio::sync::Semaphore;

use super::*;

#[path = "http/plain.rs"]
mod plain;
#[path = "http/queue.rs"]
mod queue;
#[path = "http/resume.rs"]
mod resume;
#[path = "http/stop.rs"]
mod stop;
#[path = "http/work_panel.rs"]
mod work_panel;

use crate::{
    app::{
        chat::{history_router, message_router},
        conversation::work_notifications,
        inference::{embedded_anthropic::fixture as anthropic, transport::provider_transport},
    },
    core::{
        http::AppState,
        crypto::Encryption, params,
    },
};

const VISIBLE: &str = "@exec @standard Write a summary of the synthetic café & the sign < 4.";
const HIDDEN_HIGH: &str = "@exec @high Write a summary of the synthetic café & the sign < 4.";
const HIGH_WITH_REASONING: &str =
    "@effort @exec @high Write a summary of the synthetic café & the sign < 4.";

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Stage {
    Preparation,
    PreparationCorrection,
    Execution,
    External,
}

struct Provider {
    started: Semaphore,
    release: Semaphore,
    calls: Mutex<Vec<Stage>>,
    reasoning: Mutex<Vec<Option<String>>>,
}

#[derive(Debug, sqlx::FromRow)]
struct Delivery {
    work: Uuid,
    acknowledgement: Uuid,
    notification: Uuid,
    round: Uuid,
    action: String,
}

#[tokio::test]
#[ignore = "requires synchronized disposable PostgreSQL and the pinned Claude Agent executable"]
async fn postgres_chat_http_explicit_work_accepts_literal_and_hidden_controls_once() {
    crate::core::tls::install_default();
    let pool = PgPoolOptions::new()
        .max_connections(12)
        .connect(&std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL").unwrap())
        .await
        .unwrap();
    assert_eq!(std::env::var("APP_ENV").as_deref(), Ok("test"));
    assert_eq!(
        sqlx::query_scalar::<_, String>("SELECT current_database()")
            .fetch_one(&pool)
            .await
            .unwrap(),
        "rust_test"
    );
    crate::app::llm::fixture_catalog::with_catalog_slot(
        &pool, "anthropic-api", explicit_chat(pool.clone()),
    ).await;
}

async fn explicit_chat(pool: PgPool) {
    let provider = Arc::new(Provider {
        started: Semaphore::new(0),
        release: Semaphore::new(0),
        calls: Mutex::new(Vec::new()),
        reasoning: Mutex::new(Vec::new()),
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let upstream_url = format!("http://{}/v1", listener.local_addr().unwrap());
    let upstream = Router::new()
        .route("/v1/messages", post(explicit_model))
        .route("/v1/messages/count_tokens", post(|| async { Json(json!({"input_tokens":7})) }))
        .route("/v1/external/galaris/capabilities", axum::routing::get(|| async {
            Json(json!({"authorization_protocol":"galaris.runtime-authorization/v1","resumable_runs":true}))
        }))
        .route("/v1/external/galaris/runs", post(external))
        .route("/v1/external/galaris/runs/{actor}", axum::routing::get(
            |axum::extract::Path(actor): axum::extract::Path<String>| async move {
                Json(json!({"status":"completed","runtime_run_id":actor,"result":ANSWER}))
            }))
        .with_state(provider.clone());
    let upstream = tokio::spawn(async move { axum::serve(listener, upstream).await.unwrap() });
    let source = Source::seed(&pool, &upstream_url).await;
    let read_role: i32 =
        sqlx::query_scalar("INSERT INTO public.roles(code) VALUES($1) RETURNING id")
            .bind(format!("chat-work-viewer-{}", source.room.simple()))
            .fetch_one(&pool)
            .await
            .unwrap();
    sqlx::query("INSERT INTO public.role_privileges(role_id,privilege_id) SELECT $1,id FROM public.privileges WHERE code='CHAT_ACCESS'")
        .bind(read_role).execute(&pool).await.unwrap();
    sqlx::query("INSERT INTO public.assignments(user_id,role_id,is_default) VALUES($1,$2,false)")
        .bind(source.requester)
        .bind(read_role)
        .execute(&pool)
        .await
        .unwrap();
    let master = std::env::var("ENCRYPTION_MASTER_KEY")
        .unwrap_or_else(|_| "synthetic legacy master passphrase 01".to_owned());
    let encryption = Arc::new(Encryption::from_master_key(Some(&master), false).unwrap());
    anthropic::configure(&pool, source.model, None, &upstream_url, &encryption).await;
    let key = params::auth_key(&pool, &encryption).await.unwrap();
    let sender = token(
        source.requester,
        source.role,
        "requester",
        source.room,
        &key,
    );
    let outsider = token(source.other, source.role, "other", source.room, &key);
    let viewer = token(source.requester, read_role, "requester", source.room, &key);
    let shutdown = CancellationToken::new();
    let state = AppState {
        pool: pool.clone(),
        secure_cookies: false,
        encryption: Some(encryption.clone()),
        shutdown: shutdown.clone(),
    };
    let listener = tokio::net::TcpListener::bind("127.0.0.1:8000").await.unwrap();
    let endpoint = format!(
        "http://{}/api/chat/rooms/{}/messages",
        listener.local_addr().unwrap(),
        source.room
    );
    let app = message_router::routes()
        .merge(crate::app::chat::activity_router::routes())
        .merge(history_router::routes())
        .merge(crate::app::inference::embedded_anthropic::routes())
        .with_state(state);
    let server = tokio::spawn(async move {
        axum::serve(listener, app.into_make_service_with_connect_info::<std::net::SocketAddr>())
            .await.unwrap()
    });
    let worker_handle = tokio::spawn(native_text::serve(
        pool.clone(),
        Some(encryption.clone()),
        shutdown.clone(),
    ));
    let start_inference = || {
        let stop = shutdown.child_token();
        let handle = tokio::spawn(worker::serve(
            pool.clone(),
            Some(encryption.clone()),
            stop.clone(),
        ));
        (stop, handle)
    };
    let (stop_inference, inference) = start_inference();
    let notifications = tokio::spawn(work_notifications::serve(pool.clone(), shutdown.clone()));
    let transport = provider_transport().unwrap();
    let client = transport.inner().unwrap();

    let unsupported_plan = json!({
        "client_message_id":Uuid::new_v4(),"text":format!("@work @plan {SOURCE_TEXT}"),
        "text_format":"composer","expected_deep":false,"language":"en",
    });
    let (status, error) = send(client, &endpoint, &sender, &unsupported_plan).await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(error["code"], "chat_high_model_unavailable", "{error}");
    assert!(error["detail"].as_str().unwrap().contains("High text"));
    assert!(messages(&pool, source.room).await.is_empty());
    assert_eq!(
        sqlx::query_scalar::<_, i64>(
            "SELECT count(*) FROM public.llm_inferences WHERE requester_user_id=$1"
        )
        .bind(source.requester)
        .fetch_one(&pool)
        .await
        .unwrap(),
        0
    );

    let mut previous_deliveries = Vec::new();
    let mut reply_to: Option<Uuid> = None;
    let cases = [
        (
            COMMAND,
            VISIBLE,
            "standard",
            false,
            None,
            "direct-submit:5d5dcfb7cec7e712c6e2813065c39132",
        ),
        (
            HIGH_WITH_REASONING,
            HIDDEN_HIGH,
            "high",
            true,
            // Make the explicit override distinguishable both from the
            // requested model tier and from the bundled client's default.
            Some("low"),
            "direct-submit:97e77f764cf5fca0cc5e97f3bcec325c",
        ),
    ];
    for (number, (text, visible, effort, hidden, reasoning, action)) in
        cases.into_iter().enumerate()
    {
        if hidden {
            // A legacy assignment must not redirect a newly prepared Work.
            crate::app::mcp::system::ensure_system_token(&pool, source.agent, &encryption)
                .await
                .unwrap();
            assign_external_executor(&pool, source.agent, &upstream_url).await;
        }
        let payload = json!({
            "client_message_id":Uuid::new_v4(),"text":text,"text_format":"composer",
            "work_requested":hidden,"expected_deep":false,"language":"en",
            "reply_to_message_id":reply_to,
            "reasoning_effort_override":reasoning,
        });
        let response = send(client, &endpoint, &outsider, &payload).await;
        assert_eq!(response.0, StatusCode::FORBIDDEN, "{:?}", response.1);
        assert_eq!(
            send(client, &endpoint, &viewer, &payload).await.0,
            StatusCode::FORBIDDEN
        );
        let (status, accepted) = send(client, &endpoint, &sender, &payload).await;
        assert_eq!(status, StatusCode::CREATED, "{accepted}");
        assert_eq!(accepted["direction"], "inbound");
        assert_eq!(accepted["text"], visible);
        assert_eq!(accepted["room_id"], json!(source.room));
        let message: Uuid = serde_json::from_value(accepted["id"].clone()).unwrap();
        tokio::time::timeout(Duration::from_secs(20), provider.started.acquire())
            .await
            .expect("native HTTP Work preparation reached the provider")
            .unwrap()
            .forget();
        let (metadata, seal, run, compact): (Value, Value, Uuid, Value) = sqlx::query_as(
            "SELECT m.metadata, i.authority->'origin_claim', i.id, i.request
             FROM public.messenger_messages m
             JOIN public.llm_inferences i ON i.authority->'conversation_input_id'=to_jsonb(m.id)
               AND i.request->>'purpose'='conversation.work_objective'
             WHERE m.id=$1",
        )
        .bind(message)
        .fetch_one(&pool)
        .await
        .unwrap();
        assert!(compact["run_file"].is_string());
        assert!(compact.get("prompt").is_none());
        let request = crate::app::inference::store::hydrate_input(run, compact).await.unwrap();
        assert_eq!(metadata["work_reasoning_effort"], json!(reasoning));
        if hidden {
            assert_eq!(metadata["work_requested"], true);
            assert!(
                request["prompt"]
                    .as_str()
                    .unwrap()
                    .contains("Reply reference (quoted Chat message)")
            );
        }
        assert_eq!(seal["reasoning_effort_override"], json!(reasoning));
        assert!(seal.get("external_target").is_none());
        assert_eq!(seal["round"]["reasoning_effort"], json!(reasoning));
        assert_eq!(request["parameters"]["reasoning_effort"], json!(reasoning));
        let (status, repeated) = send(client, &endpoint, &sender, &payload).await;
        assert_eq!(
            (status, &repeated["id"]),
            (StatusCode::CREATED, &accepted["id"])
        );
        let mut changed = payload.clone();
        let changed_effort = if effort == "high" {
            "@standard"
        } else {
            "@high"
        };
        changed["text"] = json!(text.replace(&format!("@{effort}"), changed_effort));
        assert_eq!(
            send(client, &endpoint, &sender, &changed).await.0,
            StatusCode::CONFLICT
        );
        if hidden {
            let mut changed_control = payload.clone();
            changed_control["work_requested"] = json!(false);
            changed_control["reasoning_effort_override"] = Value::Null;
            assert_eq!(
                send(client, &endpoint, &sender, &changed_control).await.0,
                StatusCode::CONFLICT
            );
            let mut changed_reasoning = payload.clone();
            changed_reasoning["reasoning_effort_override"] = json!("medium");
            assert_eq!(
                send(client, &endpoint, &sender, &changed_reasoning).await.0,
                StatusCode::CONFLICT
            );
        }
        assert_eq!(messages(&pool, source.room).await.len(), number * 3 + 1);
        provider.release.add_permits(1);

        let delivery = tokio::time::timeout(Duration::from_secs(25), async {
            loop {
                if let Some(delivered) = delivered(&pool, message).await {
                    break delivered;
                }
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        })
        .await
        .expect("native Chat command publishes its terminal Work text");
        assert_eq!(delivery.action, action);
        let outcome = work(&pool, delivery.work).await;
        assert_eq!(outcome.status, "SUCCESS");
        assert_eq!(
            (&*outcome.forced_route, &*outcome.forced_effort),
            ("EXEC", effort)
        );
        assert_eq!(
            (outcome.agent_id, outcome.requester, outcome.source_message),
            (source.agent, source.requester, message)
        );
        assert!(outcome.objective.contains("café &amp; the sign &lt; 4"));
        assert!(outcome.objective.contains(PREPARED_CONTEXT));
        let result = outcome.result.unwrap();
        assert_eq!(result["result"], ANSWER);
        assert_eq!(result["metadata"]["model_fallback_used"], effort == "high");
        assert_eq!(result["metadata"]["model_id"], source.model);
        let identity: Value = sqlx::query_scalar(
            "SELECT data->'agent_run' FROM public.work_attempts WHERE work_id=$1 AND attempt_number=2",
        ).bind(delivery.work).fetch_one(&pool).await.unwrap();
        assert_eq!(identity["effort"], effort);
        assert_eq!(identity["executor_profile_effort"], "standard");
        let stored_reasoning: Option<String> =
            sqlx::query_scalar("SELECT reasoning_effort_override FROM public.work WHERE id=$1")
                .bind(delivery.work)
                .fetch_one(&pool)
                .await
                .unwrap();
        assert_eq!(stored_reasoning.as_deref(), reasoning);
        assert_eq!(identity["reasoning_effort"], json!(reasoning));
        if let Some(reasoning) = reasoning {
            let trace_reasoning: Value = sqlx::query_scalar(
                "SELECT execution_result#>'{messages,0,tool_arguments,reasoning_effort_override}'
                 FROM public.conversation_rounds WHERE id=$1",
            )
            .bind(delivery.round)
            .fetch_one(&pool)
            .await
            .unwrap();
            assert_eq!(trace_reasoning, reasoning);
        }
        assert!(close_cost(
            outcome.cost,
            if number == 0 { 0.039 } else { 0.026 }
        ));
        let (status, repeated) = send(client, &endpoint, &sender, &payload).await;
        assert_eq!(
            (status, &repeated["id"]),
            (StatusCode::CREATED, &accepted["id"])
        );
        let rows = messages(&pool, source.room).await;
        let [inbound, ack, notified] = &rows[number * 3..] else {
            panic!("expected one input and two outputs: {rows:?}")
        };
        assert_eq!(
            (inbound.id, ack.id, notified.id),
            (message, delivery.acknowledgement, delivery.notification)
        );
        assert_eq!(inbound.text, text);
        assert_eq!(
            ack.text,
            format!(
                "I created and started the Work “{PREPARED_LABEL}”. I’ll post its result here when it finishes."
            )
        );
        assert_eq!(notified.text, ANSWER);
        let history = client
            .get(&endpoint)
            .bearer_auth(&viewer)
            .send()
            .await
            .unwrap();
        assert_eq!(history.status(), StatusCode::OK);
        let history: Value = history.json().await.unwrap();
        assert_eq!(history["total"], (number + 1) * 3);
        let items = history["items"].as_array().unwrap();
        for (id, expected) in [
            (message, visible),
            (ack.id, &ack.text),
            (notified.id, ANSWER),
        ] {
            let item = items.iter().find(|item| item["id"] == json!(id)).unwrap();
            assert_eq!(item["text"], expected);
        }
        let purpose: Vec<(String, i32, String)> = sqlx::query_as(
            "SELECT c.purpose,c.llm_id,c.status::text FROM public.llm_calls c
             WHERE c.conversation_round_id=$1 OR c.work_id=$2 ORDER BY c.started_at,c.id",
        )
        .bind(delivery.round)
        .bind(delivery.work)
        .fetch_all(&pool)
        .await
        .unwrap();
        let mut expected: Vec<(String, i32, String)> = Vec::new();
        if number == 0 {
            expected.push((
                "conversation.work_objective".into(),
                source.model,
                "failed".into(),
            ));
            let (rejected, predecessor): (Uuid, Value) = sqlx::query_as(
                "SELECT rejected.id, event.payload#>'{request,output_retry_of}'
                 FROM public.llm_calls accepted
                 JOIN public.llm_calls rejected ON rejected.conversation_round_id=accepted.conversation_round_id
                     AND rejected.purpose=accepted.purpose AND rejected.status='failed'
                 JOIN public.llm_call_events event ON event.call_id=accepted.id AND event.sequence=1
                 WHERE accepted.conversation_round_id=$1 AND accepted.purpose='conversation.work_objective'
                   AND accepted.status='completed'",
            )
            .bind(delivery.round)
            .fetch_one(&pool)
            .await
            .unwrap();
            assert_eq!(predecessor, json!(rejected));
        }
        expected.extend([
            (
                "conversation.work_objective".into(),
                source.model,
                "completed".into(),
            ),
            ("agent.exec".into(), source.model, "completed".into()),
        ]);
        assert_eq!(purpose, expected);
        reply_to = Some(delivery.notification);
        previous_deliveries.push(delivery.work);
    }
    assert_ne!(previous_deliveries[0], previous_deliveries[1]);
    assert_eq!(
        *provider.calls.lock().unwrap(),
        [
            Stage::Preparation,
            Stage::PreparationCorrection,
            Stage::Execution,
            Stage::Preparation,
            Stage::Execution
        ]
    );
    assert_eq!(
        *provider.reasoning.lock().unwrap(),
        [
            None,
            None,
            // The first Work has no override. Only the pinned client
            // supplies the default seen by the upstream provider.
            Some("medium".to_owned()),
            Some("low".to_owned()),
            Some("low".to_owned()),
        ]
    );
    // A preparation committed before the driver change retains its target.
    // Seed this historical state before any worker can claim the request.
    stop_inference.cancel();
    inference.await.unwrap();
    // An ordinary Chat reply already occupies the unique processing slot.
    // The Work preparation must have its own attempt and control lifecycle.
    let other_round = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO conversation_rounds(id,room_id,requester_user_id,language,driver_code,status)
        VALUES($1,$2,$3,'en','internal','RUNNING')",
    )
    .bind(other_round)
    .bind(source.room)
    .bind(source.requester)
    .execute(&pool)
    .await
    .unwrap();
    let payload = json!({
        "client_message_id":Uuid::new_v4(),"text":format!("@work {SOURCE_TEXT}"),
        "text_format":"composer","expected_deep":false,"language":"en",
    });
    provider.release.add_permits(1);
    let (status, accepted) = send(client, &endpoint, &sender, &payload).await;
    assert_eq!(status, StatusCode::CREATED, "{accepted}");
    let input = serde_json::from_value(accepted["id"].clone()).unwrap();
    let panel_anchor = input;
    seed_historical_target(&pool, source.agent, input, &encryption).await;
    let round: Uuid = sqlx::query_scalar(
        "SELECT round_id FROM conversation_round_messages WHERE message_id=$1 AND role='input'",
    )
    .bind(input)
    .fetch_one(&pool)
    .await
    .unwrap();
    let control = format!(
        "{}/activity/{round}/control",
        endpoint.trim_end_matches("/messages")
    );
    for (action, expected) in [("pause", "PAUSED"), ("resume", "RUNNING")] {
        let body = json!({"action":action,"expected_attempt":1});
        let (status, result) = send(client, &control, &sender, &body).await;
        assert_eq!(status, StatusCode::OK, "{action} {result}");
        assert_eq!(result["status"], expected);
    }
    assert_eq!(
        sqlx::query_scalar::<_, String>("SELECT status FROM conversation_rounds WHERE id=$1")
            .bind(other_round)
            .fetch_one(&pool)
            .await
            .unwrap(),
        "RUNNING"
    );
    sqlx::query("DELETE FROM conversation_rounds WHERE id=$1")
        .bind(other_round)
        .execute(&pool)
        .await
        .unwrap();
    let (stop_inference, inference) = start_inference();
    let delivery = tokio::time::timeout(Duration::from_secs(30), async {
        loop {
            if let Some(delivery) = delivered(&pool, input).await {
                break delivery;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    })
    .await
    .unwrap();
    assert_eq!(
        send(client, &endpoint, &sender, &payload).await.1["id"],
        json!(input)
    );
    let answer: String =
        sqlx::query_scalar("SELECT execution_result->>'result' FROM public.work WHERE id=$1")
            .bind(delivery.work)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(answer, ANSWER);
    let journal = messages(&pool, source.room).await;
    assert!(
        journal
            .iter()
            .any(|message| message.id == delivery.notification && message.text == ANSWER)
    );
    assert_eq!(
        &provider.calls.lock().unwrap()[5..],
        &[Stage::Preparation, Stage::External]
    );
    let calls: i64 = sqlx::query_scalar("SELECT count(*) FROM public.llm_calls WHERE work_id=$1")
        .bind(delivery.work)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(calls, 0);
    stop_inference.cancel();
    inference.await.unwrap();
    // Drop the permit for the previous preparation. Block the next one until
    // its original assignment has been replaced by an equivalent-looking row.
    provider.started.try_acquire().unwrap().forget();
    let replaced = json!({
        "client_message_id":Uuid::new_v4(),"text":format!("@work @exec @standard {SOURCE_TEXT} Retargeted."),
        "text_format":"composer","expected_deep":false,"language":"en",
    });
    let (status, accepted) = send(client, &endpoint, &sender, &replaced).await;
    assert_eq!(status, StatusCode::CREATED, "{accepted}");
    let input: Uuid = serde_json::from_value(accepted["id"].clone()).unwrap();
    seed_historical_target(&pool, source.agent, input, &encryption).await;
    let (_, inference) = start_inference();
    tokio::time::timeout(Duration::from_secs(10), provider.started.acquire())
        .await
        .unwrap()
        .unwrap()
        .forget();
    sqlx::query("UPDATE public.agent_harnesses SET id=gen_random_uuid() WHERE agent_id=$1")
        .bind(source.agent)
        .execute(&pool)
        .await
        .unwrap();
    provider.release.add_permits(1);
    let closed=tokio::time::timeout(Duration::from_secs(12), async {
        loop {
            let status:Option<(String,String,bool)>=sqlx::query_as(
                "SELECT r.status,r.delivery_state,EXISTS(SELECT FROM public.work w WHERE w.messenger_message_id=$1)
                 FROM public.conversation_round_messages i JOIN public.conversation_rounds r ON r.id=i.round_id
                 WHERE i.message_id=$1 AND i.role='input' AND r.finished_at IS NOT NULL")
                .bind(input).fetch_optional(&pool).await.unwrap();
            if let Some(closed)=status {break closed;}
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }).await.unwrap();
    assert_eq!(
        closed,
        ("ERROR_RESOLVED".to_string(), "SKIPPED".to_string(), false)
    );
    assert_eq!(&provider.calls.lock().unwrap()[7..], &[Stage::Preparation]);
    shutdown.cancel();
    notifications.await.unwrap();
    inference.await.unwrap();
    worker_handle.await.unwrap();
    work_panel::exercise(&pool,client,&endpoint,&source,&key,panel_anchor,delivery.work).await;
    server.abort();
    upstream.abort();
}

async fn seed_historical_target(pool: &PgPool, agent: i32, input: Uuid, encryption: &Encryption) {
    let mut tx = pool.begin().await.unwrap();
    let endpoint = crate::app::harnesses::external::resolve(&mut tx, agent, Some(encryption))
        .await
        .unwrap()
        .unwrap();
    assert!(endpoint.target.principal.is_some());
    let updated = sqlx::query(
        "UPDATE public.llm_inferences
         SET authority=jsonb_set(authority,'{origin_claim,external_target}',$2::jsonb)
         WHERE authority->'conversation_input_id'=to_jsonb($1::uuid)
           AND request->>'purpose'='conversation.work_objective'
           AND NOT (authority->'origin_claim' ? 'external_target')",
    )
    .bind(input)
    .bind(json!(endpoint.target))
    .execute(&mut *tx)
    .await
    .unwrap();
    assert_eq!(updated.rows_affected(), 1);
    tx.commit().await.unwrap();
}

async fn assign_external_executor(pool: &PgPool, agent: i32, upstream_url: &str) {
    let catalogue = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO public.harnesses(id,name,provider_code,driver_code,enabled,model,base_url)
        VALUES($1,$2,'openai_messages','openai_messages',true,'synthetic-external',$3)",
    )
    .bind(catalogue)
    .bind(format!("Synthetic {catalogue}"))
    .bind(format!("{upstream_url}/external"))
    .execute(pool)
    .await
    .unwrap();
    sqlx::query(
        "UPDATE public.agents SET agent_driver='openai_messages',work_harness_id=$2 WHERE id=$1",
    )
    .bind(agent)
    .bind(catalogue)
    .execute(pool)
    .await
    .unwrap();
    sqlx::query("INSERT INTO public.agent_harnesses(id,agent_id,harness_id,provider_code,lifecycle_status,capabilities)
        VALUES($1,$2,$3,'openai_messages','ready','[\"execute\"]')")
        .bind(Uuid::new_v4()).bind(agent).bind(catalogue).execute(pool).await.unwrap();
}

async fn external(
    State(provider): State<Arc<Provider>>,
    headers: axum::http::HeaderMap,
    Json(request): Json<Value>,
) -> Json<Value> {
    assert_eq!(request["model"], "synthetic-external");
    use sha2::{Digest, Sha256};
    assert!(
        request["messages"][1]["content"]
            .as_str()
            .unwrap()
            .contains(PREPARED_CONTEXT)
    );
    provider.calls.lock().unwrap().push(Stage::External);
    Json(json!({"runtime_run_id":hex::encode(Sha256::digest(headers["x-galaris-run-context"].as_bytes()))}))
}

async fn delivered(pool: &PgPool, input: Uuid) -> Option<Delivery> {
    sqlx::query_as(
        "SELECT t.id AS work, o.message_id AS acknowledgement, l.notification_message_id AS notification,
                l.round_id AS round,l.action_key AS action
         FROM public.work t JOIN public.conversation_work_links l ON l.work_id=t.id
         JOIN public.conversation_round_messages o ON o.round_id=l.round_id AND o.role='output' AND o.sequence=1
         WHERE t.messenger_message_id=$1 AND t.status='SUCCESS' AND t.lease_token IS NULL
           AND l.notification_state='DELIVERED' AND l.notification_message_id IS NOT NULL",
    ).bind(input).fetch_optional(pool).await.unwrap()
}

fn token(user: i32, role: i32, prefix: &str, room: Uuid, key: &str) -> String {
    encode(&Header::default(), &json!({
        "user_id":user,"role_id":role,"sub":format!("{prefix}-{}@example.invalid",room.simple()),
        "exp":chrono::Utc::now().timestamp()+600,
    }), &EncodingKey::from_secret(key.as_bytes()).expect("valid test signing key")).unwrap()
}

async fn send(
    client: &reqwest::Client,
    endpoint: &str,
    bearer: &str,
    body: &Value,
) -> (StatusCode, Value) {
    let response = client
        .post(endpoint)
        .bearer_auth(bearer)
        .header(CONTENT_TYPE, "application/json")
        .body(body.to_string())
        .send()
        .await
        .unwrap();
    let code = response.status();
    (code, response.json().await.unwrap())
}

async fn explicit_model(
    State(provider): State<Arc<Provider>>,
    headers: axum::http::HeaderMap,
    Json(request): Json<Value>,
) -> impl IntoResponse {
    assert_eq!(headers.get("x-api-key").unwrap(), anthropic::SECRET);
    assert_eq!(request["model"], anthropic::EXECUTOR);
    assert!(request["messages"].to_string().contains(SOURCE_TEXT));
    provider.reasoning.lock().unwrap().push(
        request["output_config"]["effort"]
            .as_str()
            .map(str::to_owned),
    );
    let (block, delta, reason) = if request["tools"][0]["name"] == "final_result" {
        assert_eq!(request["tools"].as_array().unwrap().len(), 1);
        let feedback = request["messages"]
            .as_array()
            .unwrap()
            .iter()
            .flat_map(|m| m["content"].as_array().into_iter().flatten())
            .find(|b| b["type"] == "tool_result");
        let first = {
            let mut observed = provider.calls.lock().unwrap();
            let first = observed.is_empty();
            observed.push(if feedback.is_some() {
                Stage::PreparationCorrection
            } else {
                Stage::Preparation
            });
            first
        };
        if let Some(feedback) = feedback {
            assert_eq!(feedback["tool_use_id"], "chat_work_objective");
            assert!(
                feedback["content"]
                    .to_string()
                    .contains("textual Work objective")
            );
        } else {
            provider.started.add_permits(1);
            provider.release.acquire().await.unwrap().forget();
        }
        // No usable text remains after discarding active content.
        let context = if first {
            "<script>hidden</script>".into()
        } else {
            format!("<p>{PREPARED_CONTEXT}</p>")
        };
        let id = if feedback.is_some() {
            "chat_work_objective_corrected"
        } else {
            "chat_work_objective"
        };
        let fields = json!({"label":PREPARED_LABEL,"objective":context,"write_targets":[{"uri":"document://synthetic"}]});
        (
            json!({"type":"tool_use","id":id,"name":"final_result","input":{}}),
            json!({"type":"input_json_delta","partial_json":fields.to_string()}),
            "tool_use",
        )
    } else {
        assert!(request["messages"].to_string().contains(PREPARED_CONTEXT));
        provider.calls.lock().unwrap().push(Stage::Execution);
        (
            json!({"type":"text","text":""}),
            json!({"type":"text_delta","text":ANSWER}),
            "end_turn",
        )
    };
    let step = provider.calls.lock().unwrap().len() as u64;
    anthropic::message(anthropic::EXECUTOR, step, block, delta, reason, (7, 3))
}

// The stop test holds the first preparation until the cancellation is durable.
async fn model(
    State(provider): State<Arc<Provider>>,
    Json(request): Json<Value>,
) -> impl IntoResponse {
    assert_eq!(request["model"], MODEL);
    assert_eq!(request["temperature"], 0.0);
    assert!(request["messages"].to_string().contains(SOURCE_TEXT));
    assert_eq!(request["tools"][0]["function"]["name"], "final_result");
    provider.calls.lock().unwrap().push(Stage::Preparation);
    provider.started.add_permits(1);
    provider.release.acquire().await.unwrap().forget();
    let fields = json!({"label":PREPARED_LABEL,"objective":format!("<p>{PREPARED_CONTEXT}</p>"),"write_targets":[]});
    let delta = json!({"role":"assistant","tool_calls":[{"index":0,"id":"chat_work_objective",
        "type":"function","function":{"name":"final_result","arguments":fields.to_string()}}]});
    let chunk = json!({"id":"chat_http_work_fixture","object":"chat.completion.chunk","created":1,
        "model":MODEL,"choices":[{"index":0,"delta":delta,"finish_reason":null}]});
    let end = json!({"id":"chat_http_work_fixture","object":"chat.completion.chunk","created":1,
        "model":MODEL,"choices":[{"index":0,"delta":{},"finish_reason":"tool_calls"}],
        "usage":{"prompt_tokens":7,"completion_tokens":3,"total_tokens":10}});
    (
        [(CONTENT_TYPE, "text/event-stream")],
        format!("data: {chunk}\n\ndata: {end}\n\ndata: [DONE]\n\n"),
    )
}

async fn seed_chat_contact(pool: &PgPool, source: &Source) -> Uuid {
    let contact = Uuid::new_v4();
    sqlx::query("WITH item AS (
        INSERT INTO public.memory_items(id,owner_agent_id,resource_id,content_hash,
            source_managed,managed_source_kind,managed_source_ref,read_only)
        VALUES($1,$2,$1::uuid::text,repeat('a',64),true,'messenger_contact',$1::uuid::text,true) RETURNING id)
        INSERT INTO public.memory_contact_identities
        (id,owner_agent_id,contact_item_id,identity_kind,namespace,external_id,galaris_user_id)
        SELECT gen_random_uuid(),$2,id,'galaris_user','galaris',$3::integer::text,$3 FROM item")
        .bind(contact).bind(source.agent).bind(source.requester).execute(pool).await.unwrap();
    contact
}

async fn assert_chat_contact(pool: &PgPool, work: Uuid, contact: Uuid) {
    let matches: bool = sqlx::query_scalar("SELECT EXISTS(SELECT FROM public.work w
        JOIN public.conversation_work_links l ON l.work_id=w.id
        JOIN public.conversation_rounds r ON r.id=l.round_id
        JOIN public.messenger_messages m ON m.id=w.messenger_message_id
        WHERE w.id=$1 AND w.contact_memory_item_id=$2 AND r.contact_memory_item_id=$2
          AND m.contact_memory_item_id=$2)")
        .bind(work).bind(contact).fetch_one(pool).await.unwrap();
    assert!(matches);
}
