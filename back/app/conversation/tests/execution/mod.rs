mod memory_search;
mod approval_wait;
mod claude_approval;
mod claude_checkout;
mod claude_image;
mod incident;
mod legacy_archive;
mod native_codex;
mod steering;
mod streaming;
mod team_directory;

use std::{
    fs::{self, DirBuilder},
    net::SocketAddr,
    os::unix::fs::DirBuilderExt,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};

use axum::{Json, Router, extract::State, response::IntoResponse, routing::post};
use futures_util::stream;
use sqlx::postgres::PgPoolOptions;
use tokio_util::sync::CancellationToken;

use super::*;
use crate::app::{
    conversation::execution_port::claude_execution::ClaudeExecution,
    inference::contracts::{
        Completion, DriverEvent, DriverStream, InferenceDriver, ModelParameters, Usage,
    },
    inference::{
        embedded_anthropic,
        store::{CallAccounting, CallAdmission},
        worker,
    },
};
use crate::core::http::AppState;

async fn verified_claude_cli() -> PathBuf {
    let binary = PathBuf::from(
        std::env::var_os("GALARIS_TEST_CLAUDE_CLI").expect("set the bundled CLI path"),
    );
    let version = tokio::process::Command::new(&binary)
        .arg("--version")
        .output()
        .await
        .unwrap();
    assert!(version.status.success());
    // CLI bundled with the pinned claude-agent-sdk 0.2.200 wheel.
    assert_eq!(
        String::from_utf8_lossy(&version.stdout)
            .split_whitespace()
            .next(),
        Some("2.1.353")
    );
    binary
}

struct TextFixture;

impl InferenceDriver for TextFixture {
    fn stream(&self, _: InferenceRequest) -> DriverStream {
        Box::pin(stream::iter([Ok(DriverEvent::Completed(Completion {
            text: "Réponse synthétique".into(),
            usage: Usage {
                input_tokens: 7,
                output_tokens: 3,
                requests: 1,
                ..Usage::default()
            },
            ..Completion::default()
        }))]))
    }
}

struct Room {
    id: Uuid,
    requester: i32,
    agent_id: i32,
    agent_identity: Uuid,
    requester_identity: Uuid,
    connection_id: i32,
    service_id: i32,
    provider_id: i32,
    model_id: i32,
    model_code: String,
}

impl Room {
    async fn create(pool: &PgPool, base_url: &str) -> Self {
        let id = Uuid::new_v4();
        let unique = id.simple().to_string();
        let requester = sqlx::query_scalar(
            "INSERT INTO users (email, hashed_password, is_active) VALUES ($1, 'fixture', true) RETURNING id",
        ).bind(format!("reply-{unique}@example.invalid")).fetch_one(pool).await.unwrap();
        let title: i32 = sqlx::query_scalar(
            "INSERT INTO titles (label, gender) VALUES ('Fixture', 'N') RETURNING id",
        )
        .fetch_one(pool)
        .await
        .unwrap();
        let agent_id: i32 = sqlx::query_scalar(
            "INSERT INTO agents (user_id, title_id, first_name, last_name, code)
             VALUES ($1, $2, 'Fixture', 'Assistant', $3) RETURNING id",
        )
        .bind(requester)
        .bind(title)
        .bind(format!("reply-{unique}"))
        .fetch_one(pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO services (code, label, description, connection_schema)
             VALUES ('chat', 'Chat', '', '{}') ON CONFLICT (code) DO NOTHING",
        )
        .execute(pool)
        .await
        .unwrap();
        let service_id: i32 = sqlx::query_scalar("SELECT id FROM services WHERE code = 'chat'")
            .fetch_one(pool)
            .await
            .unwrap();
        let connection_id = sqlx::query_scalar(
            "INSERT INTO connections (service_id, agent_id, active) VALUES ($1, $2, true) RETURNING id",
        ).bind(service_id).bind(agent_id).fetch_one(pool).await.unwrap();
        let agent_identity = Uuid::new_v4();
        let requester_identity = Uuid::new_v4();
        sqlx::query(
            "INSERT INTO messenger_users (id, service_id, agent_id, external_id, display_name, is_ai)
             VALUES ($1, $2, $3, $4, 'Fixture Assistant', true)",
        ).bind(agent_identity).bind(service_id).bind(agent_id).bind(format!("agent:{agent_id}"))
         .execute(pool).await.unwrap();
        sqlx::query(
            "INSERT INTO messenger_users (id, service_id, galaris_user_id, external_id, display_name)
             VALUES ($1, $2, $3, $4, 'Fixture User')",
        ).bind(requester_identity).bind(service_id).bind(requester).bind(format!("user:{requester}"))
         .execute(pool).await.unwrap();
        sqlx::query(
            "INSERT INTO messenger_rooms (id, connection_id, external_id, label, kind, conversation_type)
             VALUES ($1, $2, $3, 'Fixture', 'direct', 'text')",
        ).bind(id).bind(connection_id).bind(id.to_string()).execute(pool).await.unwrap();
        sqlx::query(
            "INSERT INTO messenger_room_users (room_id, user_id, role)
             VALUES ($1, $2, 'member'), ($1, $3, 'owner')",
        )
        .bind(id)
        .bind(agent_identity)
        .bind(requester_identity)
        .execute(pool)
        .await
        .unwrap();
        let provider_id = sqlx::query_scalar(
            "INSERT INTO llm_providers (name, base_url) VALUES ($1, $2) RETURNING id",
        )
        .bind(format!("Conversation fixture {unique}"))
        .bind(base_url)
        .fetch_one(pool)
        .await
        .unwrap();
        let model_code = format!("reply-{unique}");
        let model_id = sqlx::query_scalar(
            "INSERT INTO llms (llm_provider_id, code, llm_name, label)
             VALUES ($1, $2, 'fixture-model', 'Fixture') RETURNING id",
        )
        .bind(provider_id)
        .bind(&model_code)
        .fetch_one(pool)
        .await
        .unwrap();
        Self {
            id,
            requester,
            agent_id,
            agent_identity,
            requester_identity,
            connection_id,
            service_id,
            provider_id,
            model_id,
            model_code,
        }
    }

    async fn inbound(&self, pool: &PgPool) -> Uuid {
        let message = Uuid::new_v4();
        sqlx::query(
            "INSERT INTO messenger_messages (id, connection_id, service_id, platform, remote_message_id,
               direction, messenger_room_id, messenger_user_id, sender_messenger_user_id, requester_user_id,
               room_id, user_id, text, status)
             VALUES ($1, $2, $3, 'internal', $4, 'inbound', $5, $6, $6, $7, $8, $9, 'Bonjour', 'admitted')",
        ).bind(message).bind(self.connection_id).bind(self.service_id).bind(message.to_string())
         .bind(self.id).bind(self.requester_identity).bind(self.requester).bind(self.id.to_string())
         .bind(format!("user:{}", self.requester)).execute(pool).await.unwrap();
        message
    }

    fn binding(&self) -> Value {
        json!({"model_id": self.model_id, "model_code": self.model_code, "reasoning_effort": null, "request_limit": 2})
    }

    async fn round(&self, pool: &PgPool) -> RoundClaim {
        let round_id = Uuid::new_v4();
        let attempt_id = Uuid::new_v4();
        let lease_token = Uuid::new_v4();
        let anchor = self.inbound(pool).await;
        sqlx::query(
            "INSERT INTO conversation_rounds (id, room_id, requester_user_id, status, lease_token,
                                              lease_owner, lease_expires_at, attempt_count)
             VALUES ($1, $2, $3, 'RUNNING', $4, 'fixture', clock_timestamp() + interval '45 seconds', 1)",
        ).bind(round_id).bind(self.id).bind(self.requester).bind(lease_token).execute(pool).await.unwrap();
        sqlx::query(
            "INSERT INTO conversation_round_attempts (id, round_id, attempt_number, worker_id, lease_token, inference_admission)
             VALUES ($1, $2, 1, 'fixture', $3, $4)",
        ).bind(attempt_id).bind(round_id).bind(lease_token).bind(self.binding()).execute(pool).await.unwrap();
        sqlx::query(
            "INSERT INTO conversation_round_messages (round_id, message_id, role, sequence)
             VALUES ($1, $2, 'input', 1)",
        )
        .bind(round_id)
        .bind(anchor)
        .execute(pool)
        .await
        .unwrap();
        RoundClaim {
            round_id,
            attempt_id,
            lease_token,
            agent_id: self.agent_id,
            model_id: self.model_id,
            model_code: self.model_code.clone(),
            reasoning_effort: None,
            request_limit: Some(2),
        }
    }

    async fn deep(&self, pool: &PgPool, driver: DeepDriver) -> (DeepClaim, Uuid) {
        let session_id = Uuid::new_v4();
        sqlx::query(
            "INSERT INTO deep_sessions (id, room_id, agent_id, requester_user_id, driver_code, target)
             VALUES ($1, $2, $3, $4, $5, $6)",
        ).bind(session_id).bind(self.id).bind(self.agent_id).bind(self.requester).bind(driver.code()).bind(json!({
            "provider_code": driver.code(), "target_ref": format!("agent:{}:driver:{}", self.agent_id, driver.code()),
            "transport": "embedded", "ready": true,
        })).execute(pool).await.unwrap();
        self.deep_in_session(pool, driver, session_id).await
    }

    async fn deep_in_session(
        &self,
        pool: &PgPool,
        driver: DeepDriver,
        session_id: Uuid,
    ) -> (DeepClaim, Uuid) {
        let submission_id = Uuid::new_v4();
        let lease_token = Uuid::new_v4();
        let anchor = self.inbound(pool).await;
        let mut binding = self.binding();
        binding["claim"] = json!(lease_token);
        sqlx::query(
            "INSERT INTO deep_submissions (id, session_id, message_id, state, last_sequence, lease_token, lease_until, inference_admission)
             VALUES ($1, $2, $3, 'running', 0, $4, clock_timestamp() + interval '45 seconds', $5)",
        ).bind(submission_id).bind(session_id).bind(anchor).bind(lease_token).bind(binding).execute(pool).await.unwrap();
        (
            DeepClaim {
                session_id,
                submission_id,
                lease_token,
                agent_id: self.agent_id,
                model_id: self.model_id,
                model_code: self.model_code.clone(),
                reasoning_effort: None,
                request_limit: Some(2),
                driver,
            },
            anchor,
        )
    }

    async fn infer(
        &self,
        pool: &PgPool,
        store: &InferenceStore,
        id: Uuid,
        request: &InferenceRequest,
    ) {
        self.infer_with_cost(pool, store, id, request, 0.0, true)
            .await;
    }

    async fn infer_with_cost(
        &self,
        pool: &PgPool,
        store: &InferenceStore,
        id: Uuid,
        request: &InferenceRequest,
        cost: f64,
        success: bool,
    ) {
        let claim = store.claim(id).await.unwrap().unwrap();
        let mut transaction = pool.begin().await.unwrap();
        let scope = authorize_call(&mut transaction, id, request, &claim.authority, None)
            .await
            .unwrap();
        assert_eq!(scope.agent_id, self.agent_id);
        let call_id = store
            .start_call_in(
                &mut transaction,
                &claim.lease,
                &CallAdmission {
                    llm_id: self.model_id,
                    provider_id: self.provider_id,
                    provider_code: None,
                    provider_name: "Fixture",
                    model: "fixture-model",
                    run_id: request.run_id,
                    work_id: None,
                    work_attempt_id: None,
                    conversation_round_id: scope.conversation_round_id,
                    deep_session_id: scope.deep_session_id,
                    deep_submission_id: scope.deep_submission_id,
                    agent_id: Some(self.agent_id),
                    purpose: &request.purpose,
                    priority: 1,
                    codex: None,
                },
            )
            .await
            .unwrap();
        transaction.commit().await.unwrap();
        renew_call(pool, id, request, &claim.authority, None)
            .await
            .unwrap();
        let mut result = InferenceFacade::run(&TextFixture, request.clone()).await;
        if !success {
            result.fail(InferenceError::Provider("Synthetic paid failure"));
        }
        assert_eq!(
            store
                .settle_call(
                    &claim.lease,
                    call_id,
                    &result,
                    CallAccounting {
                        cost,
                        ..Default::default()
                    },
                    false
                )
                .await
                .unwrap(),
            if success {
                InferenceState::Completed
            } else {
                InferenceState::Failed
            },
        );
    }

    fn request(&self, origin: InferenceOrigin, run_id: Uuid, purpose: &str) -> InferenceRequest {
        InferenceRequest {
            origin,
            run_id,
            llm_id: self.model_id,
            prompt: "Réponds au message.".into(),
            system_prompt: String::new(),
            history: vec![],
            parameters: ModelParameters::default(),
            output: Output::Text,
            deadline_seconds: None,
            purpose: purpose.into(),
        }
    }
}

async fn model(
    State(calls): State<Arc<AtomicUsize>>,
    Json(request): Json<Value>,
) -> impl IntoResponse {
    assert_eq!(request["model"], "fixture-model");
    assert_eq!(request["messages"][0]["content"], "Réponds au message.");
    assert_eq!(request["stream"], true);
    calls.fetch_add(1, Ordering::SeqCst);
    let text = json!({
        "id":"chatcmpl_conversation_fixture","object":"chat.completion.chunk","created":1,
        "model":"fixture-model","choices":[{"index":0,"delta":{"role":"assistant",
        "content":"Réponse synthétique"},"finish_reason":null}]
    });
    let end = json!({
        "id":"chatcmpl_conversation_fixture","object":"chat.completion.chunk","created":1,
        "model":"fixture-model","choices":[{"index":0,"delta":{},"finish_reason":"stop"}],
        "usage":{"prompt_tokens":7,"completion_tokens":3,"total_tokens":10}
    });
    (
        [("content-type", "text/event-stream")],
        format!("data: {text}\n\ndata: {end}\n\ndata: [DONE]\n\n"),
    )
}

async fn test_pool() -> PgPool {
    let url = std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL")
        .expect("Set GALARIS_INFERENCE_TEST_DATABASE_URL to the disposable test PostgreSQL URL");
    let pool = PgPoolOptions::new()
        .max_connections(4)
        .connect(&url)
        .await
        .unwrap();
    let current: String = sqlx::query_scalar("SELECT current_database()")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(current, "rust_test");
    pool
}

#[tokio::test]
#[ignore = "requires the disposable PostgreSQL integration database after DbAdmin"]
async fn postgres_agent_text_round_and_deep_reply_cannot_replay_or_survive_lease_revocation() {
    let pool = test_pool().await;
    let tcp = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base_url = format!("http://{}/v1", tcp.local_addr().unwrap());
    let calls = Arc::new(AtomicUsize::new(0));
    let router = Router::new()
        .route("/v1/chat/completions", post(model))
        .with_state(calls.clone());
    let server = tokio::spawn(async move { axum::serve(tcp, router).await.unwrap() });
    let store = InferenceStore::new(pool.clone());
    let room = Room::create(&pool, &base_url).await;
    let mut defaults = pool.begin().await.unwrap();
    let profile: i32 = sqlx::query_scalar(
        "INSERT INTO llm_profiles (code, label, created_at, updated_at, text_low_llm_id)
         VALUES ($1,'Fixture',now(),now(),$2) RETURNING id",
    )
    .bind(&room.model_code)
    .bind(room.model_id)
    .fetch_one(&mut *defaults)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO params (name,value) VALUES ('llm_profile_id',$1)
                 ON CONFLICT (name) DO UPDATE SET value = EXCLUDED.value",
    )
    .bind(profile.to_string())
    .execute(&mut *defaults)
    .await
    .unwrap();
    sqlx::query("INSERT INTO params(name,value) VALUES
        ('ai.galaris-operating-prompt','Shared synthetic policy'),
        ('ai.conversation-executor-system-prompt','Custom conversation policy')
        ON CONFLICT(name) DO UPDATE SET value=excluded.value")
        .execute(&mut *defaults).await.unwrap();
    let (inherited, system) = crate::app::conversation::text_admission::model_context(
        &mut defaults,
        room.agent_id,
        "fr",
        crate::app::conversation::text_admission::TextTier::Conversation,
    )
    .await
    .unwrap();
    assert_eq!(inherited.id, room.model_id);
    assert_eq!(system.split_once("\n\nAgent:").unwrap().0,
        "Shared synthetic policy\n\nCustom conversation policy");
    defaults.rollback().await.unwrap();
    let round = room.round(&pool).await;
    let recovered_incident = incident_before_success(
        &pool,
        round.round_id,
        round.agent_id,
        Some(round.round_id),
        None,
        false,
    )
    .await;
    let wrong_scope =
        incident_before_success(&pool, round.round_id, round.agent_id, None, None, false).await;
    let arrived_late = incident_before_success(
        &pool,
        round.round_id,
        round.agent_id,
        Some(round.round_id),
        None,
        true,
    )
    .await;
    let request = room.request(round.origin(), round.round_id, "conversation.text");
    let mut transaction = pool.begin().await.unwrap();
    let id = enqueue_round(&mut transaction, &store, round.clone(), &request)
        .await
        .unwrap();
    assert_eq!(
        enqueue_round(&mut transaction, &store, round.clone(), &request)
            .await
            .unwrap(),
        id
    );
    transaction.commit().await.unwrap();
    worker::execute(id, &store, &pool, None, &CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    assert_eq!(
        store.read(id).await.unwrap().status,
        InferenceState::Completed
    );
    assert_eq!(
        project_terminal(&pool, &store, id, None).await.unwrap(),
        Projection::NoLongerOwned
    );
    let result: (String, String, String, Uuid, bool, bool) = sqlx::query_as(
        "SELECT r.status, r.delivery_state, m.text, m.sender_messenger_user_id, l.consumed_at IS NOT NULL,
                r.effect_started AND r.effect_started_at IS NOT NULL
         FROM conversation_rounds r JOIN conversation_round_messages o ON o.round_id = r.id AND o.role = 'output'
         JOIN messenger_messages m ON m.id = o.message_id
         JOIN conversation_round_messages l ON l.round_id = r.id AND l.role = 'input'
         WHERE r.id = $1",
    ).bind(round.round_id).fetch_one(&pool).await.unwrap();
    assert_eq!(
        result,
        (
            "SUCCEEDED".into(),
            "DELIVERED".into(),
            "Réponse synthétique".into(),
            room.agent_identity,
            true,
            true
        )
    );
    assert!(recovered_at(&pool, recovered_incident).await.is_some());
    assert!(recovered_at(&pool, wrong_scope).await.is_none());
    assert!(recovered_at(&pool, arrived_late).await.is_none());

    let recoverable = room.round(&pool).await;
    let locked_incident = incident_before_success(
        &pool,
        recoverable.round_id,
        recoverable.agent_id,
        Some(recoverable.round_id),
        None,
        false,
    )
    .await;
    let request = room.request(
        recoverable.origin(),
        recoverable.round_id,
        "conversation.text",
    );
    let mut transaction = pool.begin().await.unwrap();
    let id = enqueue_round(&mut transaction, &store, recoverable.clone(), &request)
        .await
        .unwrap();
    transaction.commit().await.unwrap();
    // A heartbeat must still extend a live lease near expiry. The next
    // projection tests that the recorded completion, not the recovery
    // clock, decides whether the reply can be published.
    let short: DateTime<Utc> = sqlx::query_scalar(
        "UPDATE conversation_rounds SET lease_expires_at=clock_timestamp()+interval '20 seconds'
         WHERE id=$1 RETURNING lease_expires_at",
    )
    .bind(recoverable.round_id)
    .fetch_one(&pool)
    .await
    .unwrap();
    room.infer(&pool, &store, id, &request).await;
    assert!(
        sqlx::query_scalar::<_, bool>(
            "SELECT lease_expires_at>$2 FROM conversation_rounds WHERE id=$1",
        )
        .bind(recoverable.round_id)
        .bind(short)
        .fetch_one(&pool)
        .await
        .unwrap()
    );
    sqlx::query(
        "UPDATE conversation_rounds r SET lease_expires_at = l.completed_at + interval '1 microsecond'
         FROM llm_inference_attempts l WHERE r.id = $1 AND l.inference_id = $2",
    ).bind(recoverable.round_id).bind(id).execute(&pool).await.unwrap();
    assert!(
        sqlx::query_scalar::<_, bool>(
            "SELECT lease_expires_at < clock_timestamp() FROM conversation_rounds WHERE id = $1",
        )
        .bind(recoverable.round_id)
        .fetch_one(&pool)
        .await
        .unwrap()
    );
    let mut incident_lock = pool.begin().await.unwrap();
    sqlx::query("SELECT id FROM failure_incidents WHERE id=$1 FOR UPDATE")
        .bind(locked_incident)
        .execute(&mut *incident_lock)
        .await
        .unwrap();
    tokio::time::timeout(
        std::time::Duration::from_secs(5),
        recover_terminal(&pool, &store, None),
    )
    .await
    .expect("incident observation must not block a committed reply")
    .unwrap();
    incident_lock.rollback().await.unwrap();
    recover_terminal(&pool, &store, None).await.unwrap();
    let outputs: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM conversation_round_messages WHERE round_id = $1 AND role = 'output'",
    )
    .bind(recoverable.round_id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(outputs, 1);
    assert!(recovered_at(&pool, locked_incident).await.is_none());

    let replaced = room.round(&pool).await;
    let replaced_incident = incident_before_success(
        &pool,
        replaced.round_id,
        replaced.agent_id,
        Some(replaced.round_id),
        None,
        false,
    )
    .await;
    let request = room.request(replaced.origin(), replaced.round_id, "conversation.text");
    let mut transaction = pool.begin().await.unwrap();
    let id = enqueue_round(&mut transaction, &store, replaced.clone(), &request)
        .await
        .unwrap();
    transaction.commit().await.unwrap();
    room.infer(&pool, &store, id, &request).await;
    sqlx::query("UPDATE conversation_rounds SET lease_token = gen_random_uuid() WHERE id = $1")
        .bind(replaced.round_id)
        .execute(&pool)
        .await
        .unwrap();
    recover_terminal(&pool, &store, None).await.unwrap();
    assert_eq!(
        project_terminal(&pool, &store, id, None).await.unwrap(),
        Projection::NoLongerOwned
    );
    let outputs: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM conversation_round_messages WHERE round_id = $1 AND role = 'output'",
    )
    .bind(replaced.round_id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(outputs, 0);
    assert!(recovered_at(&pool, replaced_incident).await.is_none());

    let denied_room = Room::create(&pool, &base_url).await;
    let denied = denied_room.round(&pool).await;
    let request = denied_room.request(denied.origin(), denied.round_id, "conversation.text");
    let mut transaction = pool.begin().await.unwrap();
    let id = enqueue_round(&mut transaction, &store, denied.clone(), &request)
        .await
        .unwrap();
    transaction.commit().await.unwrap();
    sqlx::query("UPDATE conversation_rounds SET lease_token = gen_random_uuid() WHERE id = $1")
        .bind(denied.round_id)
        .execute(&pool)
        .await
        .unwrap();
    worker::execute(id, &store, &pool, None, &CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    let denied = store.read(id).await.unwrap();
    assert_eq!(denied.status, InferenceState::Failed);
    assert!(denied.attempts[0].call_ids.is_empty());

    let deep_room = Room::create(&pool, &base_url).await;
    let (deep, anchor) = deep_room.deep(&pool, DeepDriver::Internal).await;
    let recovered_deep = incident_before_success(
        &pool,
        deep.submission_id,
        deep.agent_id,
        None,
        Some(deep.submission_id),
        false,
    )
    .await;
    let unrelated_deep =
        incident_before_success(&pool, deep.submission_id, deep.agent_id, None, None, false).await;
    let request = deep_room.request(deep.origin(), deep.submission_id, "conversation.deep");
    let mut transaction = pool.begin().await.unwrap();
    let id = enqueue_deep(&mut transaction, &store, deep.clone(), &request)
        .await
        .unwrap();
    transaction.commit().await.unwrap();
    worker::execute(id, &store, &pool, None, &CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(calls.load(Ordering::SeqCst), 2);
    assert_eq!(
        store.read(id).await.unwrap().status,
        InferenceState::Completed
    );
    assert_eq!(
        project_terminal(&pool, &store, id, None).await.unwrap(),
        Projection::NoLongerOwned
    );
    let result: (String, String, bool) = sqlx::query_as(
        "SELECT d.state, m.reply_to, e.payload ? 'reply_hash' AND NOT e.payload ? 'content'
         FROM deep_submissions d JOIN messenger_messages m ON m.id = d.response_message_id
         JOIN deep_events e ON e.submission_id = d.id AND e.kind = 'text' WHERE d.id = $1",
    )
    .bind(deep.submission_id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(result, ("completed".into(), anchor.to_string(), true));
    assert_eq!(
        streaming::events(&pool, deep_room.id, deep.submission_id, 0, 10).await,
        [(1, json!({"content":"Réponse synthétique"}))]
    );
    assert!(recovered_at(&pool, recovered_deep).await.is_some());
    assert!(recovered_at(&pool, unrelated_deep).await.is_none());
    let synthetic = [
        recovered_incident,
        wrong_scope,
        arrived_late,
        locked_incident,
        replaced_incident,
        recovered_deep,
        unrelated_deep,
    ];
    let mut cleanup = pool.begin().await.unwrap();
    sqlx::query(
        "DELETE FROM public.llm_calls
                 WHERE id IN (SELECT llm_call_id FROM public.failure_incidents WHERE id=ANY($1))",
    )
    .bind(&synthetic[..])
    .execute(&mut *cleanup)
    .await
    .unwrap();
    let patterns: Vec<Uuid> = sqlx::query_scalar(
        "DELETE FROM public.failure_incidents WHERE id=ANY($1) RETURNING pattern_id",
    )
    .bind(&synthetic[..])
    .fetch_all(&mut *cleanup)
    .await
    .unwrap();
    sqlx::query(
        "DELETE FROM public.failure_patterns p WHERE id=ANY($1)
                 AND NOT EXISTS (SELECT FROM public.failure_incidents i WHERE i.pattern_id=p.id)",
    )
    .bind(patterns)
    .execute(&mut *cleanup)
    .await
    .unwrap();
    cleanup.commit().await.unwrap();
    server.abort();
}

async fn incident_before_success(
    pool: &PgPool,
    run: Uuid,
    agent: i32,
    round: Option<Uuid>,
    deep: Option<Uuid>,
    arrived_late: bool,
) -> Uuid {
    let mut tx = pool.begin().await.unwrap();
    let call_id = if let Some(submission) = deep {
        let id = Uuid::new_v4();
        sqlx::query(
            "INSERT INTO public.llm_calls
              (id,deep_submission_id,agent_run_id,agent_id,provider_name,requested_model,
               effective_model,status,stream,request_messages,prompt,system_prompt,response_text,
               reasoning,tool_calls,usage,input_tokens,output_tokens,total_tokens,cache_read_tokens,
               cache_write_tokens,reasoning_tokens,started_at,duration,created_at,updated_at)
             VALUES ($1,$2,$3,$4,'Synthetic','synthetic','synthetic','failed',false,
                     '[]','','','','','[]','{}',0,0,0,0,0,0,now(),0,now(),now())",
        )
        .bind(id)
        .bind(submission)
        .bind(run)
        .bind(agent)
        .execute(&mut *tx)
        .await
        .unwrap();
        Some(id)
    } else {
        None
    };
    let key = format!("synthetic-conversation-incident:{}", Uuid::new_v4());
    let id = crate::app::incident::record(
        &mut tx,
        crate::app::incident::FailureEvent {
            idempotency_key: &key,
            agent_id: Some(agent),
            conversation_round_id: round,
            llm_call_id: call_id,
            run_uuid: Some(run),
            occurred_at: Utc::now() + chrono::Duration::minutes(if arrived_late { 5 } else { -5 }),
            error_message: "Synthetic previous conversation failure",
            ..Default::default()
        },
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();
    id
}

async fn recovered_at(pool: &PgPool, incident: Uuid) -> Option<DateTime<Utc>> {
    sqlx::query_scalar("SELECT recovered_at FROM public.failure_incidents WHERE id=$1")
        .bind(incident)
        .fetch_one(pool)
        .await
        .unwrap()
}

#[tokio::test]
#[ignore = "requires the disposable PostgreSQL integration database after DbAdmin"]
async fn postgres_agent_native_text_retries_the_frozen_request_once_after_failure_or_expiry() {
    crate::core::tls::install_default();
    let pool = test_pool().await;
    let store = InferenceStore::new(pool.clone());
    #[derive(PartialEq)]
    enum Scenario {
        Failed,
        AccessDeniedOnRetry,
        ProviderRejected,
        Deadline,
        Expired,
        StorageFailure,
        LateSuccess,
        LateFailure,
        Revoked,
        PaidRetry(bool),
    }
    use Scenario::*;
    for scenario in [
        Failed,
        AccessDeniedOnRetry,
        ProviderRejected,
        Deadline,
        Expired,
        StorageFailure,
        LateSuccess,
        LateFailure,
        Revoked,
        PaidRetry(true),
        PaidRetry(false),
    ] {
        let late_success = scenario == LateSuccess;
        let expired = matches!(scenario, Expired | LateSuccess | LateFailure | Revoked);
        let room = Room::create(&pool, "http://127.0.0.1:1/v1").await;
        let round = room.round(&pool).await;
        sqlx::query("UPDATE conversation_rounds SET language='fr' WHERE id=$1")
            .bind(round.round_id).execute(&pool).await.unwrap();
        sqlx::query("UPDATE conversation_round_attempts SET worker_id = $2 WHERE id = $1")
            .bind(round.attempt_id)
            .bind(NATIVE_TEXT_WORKER)
            .execute(&pool)
            .await
            .unwrap();
        let request = room.request(round.origin(), round.round_id, "conversation.text");
        let mut transaction = pool.begin().await.unwrap();
        let first = enqueue_round(&mut transaction, &store, round.clone(), &request)
            .await
            .unwrap();
        transaction.commit().await.unwrap();

        let mut failure = AIResult::new(&request);
        failure.fail(if scenario == Deadline {
            InferenceError::Deadline
        } else if scenario == StorageFailure {
            InferenceError::Storage
        } else {
            InferenceError::Provider("Synthetic provider failure")
        });
        if scenario == ProviderRejected {
            failure.metadata.insert("provider_http_status".into(), json!(400));
            failure.metadata.insert("provider_error_code".into(), json!("private diagnostic"));
        }
        if matches!(scenario, PaidRetry(_)) {
            room.infer_with_cost(&pool, &store, first, &request, 0.02, false)
                .await;
        } else {
            let claimed = store.claim(first).await.unwrap().unwrap();
            let first_lease = claimed.lease;
            if scenario == Failed {
                // Simulate time spent in a tool with no provider heartbeat.
                let mut tx = pool.begin().await.unwrap();
                let remaining: DateTime<Utc> = sqlx::query_scalar(
                    "UPDATE conversation_rounds SET lease_expires_at=clock_timestamp()+interval '20 seconds'
                     WHERE id=$1 RETURNING lease_expires_at",
                )
                .bind(round.round_id)
                .fetch_one(&mut *tx)
                .await
                .unwrap();
                let scope = authorize_call(&mut tx, first, &request, &claimed.authority, None)
                    .await
                    .unwrap();
                assert!(scope.directory.is_some());
                assert!(scope.lease_until > remaining);
                let stored: DateTime<Utc> = sqlx::query_scalar(
                    "SELECT lease_expires_at FROM conversation_rounds WHERE id=$1",
                )
                .bind(round.round_id)
                .fetch_one(&mut *tx)
                .await
                .unwrap();
                assert_eq!(scope.lease_until, stored);
                tx.commit().await.unwrap();
            }
            if expired {
                sqlx::query(
                    "UPDATE conversation_rounds SET lease_expires_at = 'epoch' WHERE id = $1",
                )
                .bind(round.round_id)
                .execute(&pool)
                .await
                .unwrap();
                assert!(matches!(
                    renew_call(&pool, first, &request, &claimed.authority, None).await,
                    Err(InferenceError::Forbidden)
                ));
            }
            assert_eq!(
                store.finish(&first_lease, &failure, false).await.unwrap(),
                InferenceState::Failed
            );
        }

        recover_terminal(&pool, &store, None).await.unwrap();
        recover_terminal(&pool, &store, None).await.unwrap();
        let incidents: Vec<(String, i32)> = sqlx::query_as(
            "SELECT error_code, attempt_number FROM failure_incidents
             WHERE conversation_round_id=$1 AND run_uuid=$1 AND agent_id=$2
               AND phase='conversation_round'",
        )
        .bind(round.round_id)
        .bind(round.agent_id)
        .fetch_all(&pool)
        .await
        .unwrap();
        assert_eq!(incidents.len(), 1);
        assert_eq!(incidents[0].1, 1);
        if expired {
            assert_eq!(incidents[0].0, "round_lease_lost");
        } else if scenario == Deadline {
            assert_eq!(incidents[0].0, "deadline");
        }
        if scenario == StorageFailure {
            let terminal: (String, i32, bool) = sqlx::query_as(
                "SELECT status, attempt_count, lease_token IS NULL
                 FROM conversation_rounds WHERE id=$1",
            )
            .bind(round.round_id)
            .fetch_one(&pool)
            .await
            .unwrap();
            assert_eq!(terminal, ("ERROR_RESOLVED".into(), 1, true));
            let reason: String = sqlx::query_scalar("SELECT last_error FROM conversation_rounds WHERE id=$1")
                .bind(round.round_id).fetch_one(&pool).await.unwrap();
            assert_eq!(reason, "Le serveur n’a pas pu lire ou enregistrer les données nécessaires à la réponse. La cause précise n’a pas été enregistrée.");
            assert_failure_notice(&pool, round.round_id, &reason).await;
            continue;
        }
        let (second, lease, status): (Uuid, Uuid, String) = sqlx::query_as(
            "SELECT a.id, r.lease_token, r.status
             FROM conversation_rounds r JOIN conversation_round_attempts a
               ON a.round_id = r.id AND a.attempt_number = r.attempt_count
             WHERE r.id = $1 AND r.attempt_count = 2 AND a.lease_token = r.lease_token",
        )
        .bind(round.round_id)
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_ne!(lease, round.lease_token);
        assert_eq!(status, "RUNNING");
        assert!(!sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS(SELECT FROM messenger_messages WHERE messenger_room_id=$1 AND direction='outbound')"
        ).bind(room.id).fetch_one(&pool).await.unwrap());
        for id in [first, second] {
            let frozen: InferenceRequest =
                serde_json::from_value(store.read(id).await.unwrap().request).unwrap();
            assert_eq!(json!(frozen), json!(request));
        }
        if let PaidRetry(success) = scenario {
            room.infer_with_cost(&pool, &store, second, &request, 0.03, success)
                .await;
            for _ in 0..2 {
                recover_terminal(&pool, &store, None).await.unwrap();
                let (outcome,replies):(Value,i64)=sqlx::query_as(
                    "SELECT execution_result, (SELECT count(*) FROM public.conversation_round_messages WHERE round_id=$1 AND role='output')
                    FROM public.conversation_rounds WHERE id=$1"
                ).bind(round.round_id).fetch_one(&pool).await.unwrap();
                assert_eq!(outcome["success"], success);
                assert_eq!(replies, 1);
                if !success {
                    assert_failure_notice(&pool, round.round_id, "L’appel au fournisseur du modèle a échoué.").await;
                }
                assert_eq!(outcome["usage"]["requests"], 2);
                assert_eq!(outcome["usage"]["input_tokens"], 14);
                assert_eq!(outcome["usage"]["output_tokens"], 6);
                assert!((outcome["cost"].as_f64().unwrap() - 0.05).abs() < 1e-9);
                assert_eq!(outcome["usage"]["cost"], outcome["cost"]);
                let ids = outcome["metadata"]["llm_call_ids"].as_array().unwrap();
                assert_eq!(ids.len(), 2);
                assert_ne!(ids[0], ids[1]);
                assert_eq!(outcome["native_result"]["inference"], json!(second));
                for field in [
                    "prompt",
                    "system_prompt",
                    "result",
                    "messages",
                    "structured_output",
                ] {
                    assert!(outcome.get(field).is_none());
                }
                let mut db = pool.acquire().await.unwrap();
                let mut restored = outcome.clone();
                assert!(
                    projection::hydrate(&mut db, Uuid::new_v4(), &mut restored)
                        .await
                        .is_err()
                );
                assert_eq!(restored, outcome);
                projection::hydrate(&mut db, round.round_id, &mut restored)
                    .await
                    .unwrap();
                assert!(restored.get("native_result").is_none());
                assert_eq!(restored["prompt"], request.prompt);
                assert_eq!(
                    restored["result"],
                    if success { "Réponse synthétique" } else { "" }
                );
                assert_eq!(restored["usage"], outcome["usage"]);
                assert_eq!(
                    restored["metadata"]["llm_call_ids"],
                    outcome["metadata"]["llm_call_ids"]
                );
            }
            continue;
        }
        if late_success {
            // The provider succeeded, but its terminal result missed the
            // business lease. Preserve the accounting and withhold the body.
            room.infer(&pool, &store, second, &request).await;
        } else {
            let second_lease = store.claim(second).await.unwrap().unwrap().lease;
            if scenario == AccessDeniedOnRetry {
                failure.fail(InferenceError::Forbidden);
            }
            store.finish(&second_lease, &failure, false).await.unwrap();
        }
        if matches!(scenario, LateSuccess | LateFailure | Revoked) {
            sqlx::query("UPDATE public.conversation_rounds r SET lease_expires_at = l.completed_at - interval '1 microsecond'
                FROM public.llm_inference_attempts l WHERE r.id=$1 AND l.inference_id=$2")
                .bind(round.round_id).bind(second).execute(&pool).await.unwrap();
        }
        if scenario == Revoked {
            sqlx::query("DELETE FROM messenger_room_users WHERE room_id=$1 AND user_id=$2")
                .bind(room.id).bind(room.requester_identity).execute(&pool).await.unwrap();
        }

        recover_terminal(&pool, &store, None).await.unwrap();
        recover_terminal(&pool, &store, None).await.unwrap();
        let terminal: (String, i32, bool, bool) = sqlx::query_as(
            "SELECT r.status, r.attempt_count, r.lease_token IS NULL, l.consumed_at IS NOT NULL
             FROM conversation_rounds r JOIN conversation_round_messages l ON l.round_id = r.id
             WHERE r.id = $1 AND l.role = 'input'",
        )
        .bind(round.round_id)
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(terminal, ("ERROR_RESOLVED".into(), 2, true, true));
        if scenario == Revoked {
            assert!(sqlx::query_scalar::<_, bool>(
                "SELECT delivery_state='SKIPPED' AND NOT EXISTS(
                     SELECT FROM messenger_messages WHERE messenger_room_id=r.room_id AND direction='outbound')
                 FROM conversation_rounds r WHERE id=$1"
            ).bind(round.round_id).fetch_one(&pool).await.unwrap());
            continue;
        }
        let expected = match scenario {
            ProviderRejected => "Le fournisseur du modèle a refusé la requête. Le motif précis n’est pas disponible. (HTTP 400)",
            AccessDeniedOnRetry => "L’opération demandée n’est pas autorisée.",
            Deadline => "Le délai de réponse a expiré.",
            LateSuccess | LateFailure => "Le délai accordé au serveur pour traiter ce message a expiré avant qu’il puisse valider la réponse.",
            _ => "L’appel au fournisseur du modèle a échoué.",
        };
        assert_failure_notice(&pool, round.round_id, expected).await;
        if late_success {
            let outcome: Value = sqlx::query_scalar(
                "SELECT execution_result FROM public.conversation_rounds WHERE id=$1"
            ).bind(round.round_id).fetch_one(&pool).await.unwrap();
            assert_eq!(outcome["success"], false);
            assert_eq!(outcome["metadata"]["error_code"], "unavailable");
            assert_eq!(outcome["metadata"]["round_lease_lost"], true);
            assert!(!outcome.to_string().contains("Réponse synthétique"));
            assert_eq!(outcome["usage"]["input_tokens"], 7);
            assert_eq!(outcome["usage"]["output_tokens"], 3);
        }
    }
}

async fn assert_failure_notice(pool: &PgPool, round: Uuid, expected: &str) {
    let messages: Vec<(String, String)> = sqlx::query_as(
        "SELECT m.text, r.last_error FROM conversation_rounds r
         JOIN conversation_round_messages l ON l.round_id=r.id AND l.role='output'
         JOIN messenger_messages m ON m.id=l.message_id AND m.messenger_room_id=r.room_id
         WHERE r.id=$1 AND r.status='ERROR_RESOLVED' AND r.delivery_state='DELIVERED'
           AND r.effect_started AND r.last_error IS NOT NULL AND m.direction='outbound'
           AND m.status='accepted' AND m.deleted_at IS NULL AND m.metadata->>'conversation_round_id'=r.id::text"
    ).bind(round).fetch_all(pool).await.unwrap();
    assert_eq!(messages, [(expected.to_owned(), expected.to_owned())]);
}

struct Scratch(PathBuf);

impl Scratch {
    fn new() -> Self {
        let base =
            std::env::var_os("TMPDIR").expect("container tests require an explicit scratch path");
        let path = PathBuf::from(base).join(format!("galaris-deep-claude-test-{}", Uuid::new_v4()));
        DirBuilder::new().mode(0o700).create(&path).unwrap();
        Self(path)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// Execute only the submission admitted by this HTTP test. A global queue
/// worker could also claim unrelated work left by earlier integration tests.
pub(crate) async fn run_deep_fixture(
    pool: &PgPool,
    encryption: &Arc<Encryption>,
    id: Uuid,
    endpoint: &str,
    shutdown: CancellationToken,
) {
    let root = Scratch::new();
    let binary = std::env::var_os("GALARIS_TEST_CLAUDE_CLI").expect("set the bundled CLI path");
    let executor = ClaudeExecution::configured(pool.clone(), encryption.clone()).with_test_runtime(
        binary.into(),
        root.path().to_owned(),
        reqwest::Url::parse(endpoint)
            .unwrap()
            .join("/api/llm/anthropic")
            .unwrap(),
    );
    claude_queue::run_queued(
        id,
        false,
        &InferenceStore::new(pool.clone()),
        pool,
        encryption,
        &executor,
        shutdown,
    )
    .await
    .unwrap();
}

async fn anthropic_model(
    State(calls): State<Arc<AtomicUsize>>,
    Json(request): Json<Value>,
) -> impl IntoResponse {
    assert_eq!(request["model"], "fixture-model");
    assert_eq!(request["stream"], true);
    assert!(
        request["messages"]
            .to_string()
            .contains("Réponds au message.")
    );
    assert!(request["tools"].as_array().is_none_or(Vec::is_empty));
    let number = calls.fetch_add(1, Ordering::SeqCst);
    if number == 1 {
        let messages = request["messages"].as_array().unwrap();
        assert!(!request["messages"].to_string().contains("Synthetic progress"));
        assert!(messages.iter().any(|message| {
            message["role"] == "user"
                && message["content"]
                    .to_string()
                    .contains("Réponds au message.")
        }));
        assert!(messages.iter().any(|message| {
            message["role"] == "assistant"
                && message["content"]
                    .to_string()
                    .contains("Réponse Deep Claude")
        }));
        // Claude Code can append system environment messages after the user turn.
        let current = messages.iter().rfind(|m| m["role"] != "system").unwrap();
        assert_eq!(current["role"], "user");
        let content = current["content"].to_string();
        assert!(content.contains("Résume la réponse."));
        assert!(!content.contains("Réponds au message."));
    }
    let frames = [
        json!({"type":"message_start","message":{"type":"message","id":format!("msg_deep_fixture_{number}"),"role":"assistant",
            "model":"fixture-model","content":[],"stop_reason":null,"stop_sequence":null,
            "usage":{"input_tokens":11,"output_tokens":0}}}),
        json!({"type":"content_block_start","index":0,"content_block":{"type":"thinking","thinking":""}}),
        json!({"type":"content_block_delta","index":0,"delta":{"type":"thinking_delta","thinking":"Synthetic progress"}}),
        json!({"type":"content_block_stop","index":0}),
        json!({"type":"content_block_start","index":1,"content_block":{"type":"text","text":""}}),
        json!({"type":"content_block_delta","index":1,"delta":{"type":"text_delta","text":"Réponse Deep Claude"}}),
        json!({"type":"content_block_stop","index":1}),
        json!({"type":"message_delta","delta":{"stop_reason":"end_turn","stop_sequence":null},"usage":{"output_tokens":4}}),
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

#[tokio::test]
#[ignore = "requires synchronized disposable PostgreSQL and the pinned Claude Agent executable"]
async fn postgres_agent_official_claude_deep_delivers_one_scoped_reply() {
    let pool = test_pool().await;
    let root = Scratch::new();
    let binary = std::env::var_os("GALARIS_TEST_CLAUDE_CLI").expect("set the bundled CLI path");

    let upstream = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = upstream.local_addr().unwrap();
    let calls = Arc::new(AtomicUsize::new(0));
    let provider = Router::new()
        .route("/v1/messages", post(anthropic_model))
        .route(
            "/v1/messages/count_tokens",
            post(|| async { Json(json!({"input_tokens":11})) }),
        )
        .with_state(calls.clone());
    let server = tokio::spawn(async move { axum::serve(upstream, provider).await.unwrap() });

    let room = Room::create(&pool, &format!("http://{address}/v1")).await;
    let encryption = Arc::new(
        Encryption::from_master_key(
            Some("synthetic Deep fixture key for local tests only"),
            false,
        )
        .unwrap(),
    );
    sqlx::query("UPDATE llm_providers SET catalog_code='anthropic-api', api_key=$2 WHERE id=$1")
        .bind(room.provider_id)
        .bind(encryption.encrypt("synthetic-deep-token"))
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("UPDATE llms SET cost_per_input_token=2, cost_per_output_token=3 WHERE id=$1")
        .bind(room.model_id)
        .execute(&pool)
        .await
        .unwrap();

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

    let (deep, anchor) = room.deep(&pool, DeepDriver::ClaudeEmbedded).await;
    let mut request = room.request(deep.origin(), deep.submission_id, "conversation.deep");
    request.system_prompt = "Instructions synthétiques pour la session Deep.".into();
    request.deadline_seconds = Some(25.0);
    let store = InferenceStore::new(pool.clone());
    let executor = Arc::new(ClaudeExecution::new(
        pool.clone(),
        encryption.clone(),
        binary.into(),
        root.path().to_owned(),
    ));

    sqlx::query("UPDATE deep_sessions SET native_session='prior-opaque-session', target=target || $2 WHERE id=$1")
        .bind(deep.session_id)
        .bind(json!({"metadata":{"rust_native_text":true}}))
        .execute(&pool)
        .await
        .unwrap();
    let mut transaction = pool.begin().await.unwrap();
    assert_eq!(
        enqueue_claude_deep(
            &mut transaction,
            &store,
            deep.clone(),
            &request,
            &encryption
        )
        .await,
        Err(InferenceError::Forbidden)
    );
    transaction.rollback().await.unwrap();
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    sqlx::query("UPDATE deep_sessions SET native_session=NULL WHERE id=$1")
        .bind(deep.session_id)
        .execute(&pool)
        .await
        .unwrap();

    queue_deep_fixture(&pool, &store, &encryption, deep.clone(), &request).await;
    assert_eq!(
        store.read(deep.lease_token).await.unwrap().status,
        InferenceState::Queued
    );
    assert!(
        !store
            .pending()
            .await
            .unwrap()
            .iter()
            .any(|entry| entry.id == deep.lease_token)
    );
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    let workers = [0, 1].map(|_| {
        tokio::spawn(claude_queue::serve(
            pool.clone(),
            encryption.clone(),
            executor.clone(),
            cancellation.clone(),
        ))
    });
    let resolution = wait_deep_resolution(&pool, deep.submission_id).await;
    assert_eq!(resolution, ("completed".into(), None));
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    let delivered: (String, String) = sqlx::query_as(
        "SELECT m.reply_to, m.text FROM deep_submissions d
         JOIN messenger_messages m ON m.id = d.response_message_id WHERE d.id=$1",
    )
    .bind(deep.submission_id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(
        delivered,
        (anchor.to_string(), "Réponse Deep Claude".into())
    );
    let mut db = pool.begin().await.unwrap();
    let details = super::super::deep_control::events(
        &mut db, room.id, deep.submission_id, 0, 100, Some((room.requester, &encryption)),
    ).await.unwrap().unwrap();
    assert!(json!(details).to_string().contains("Synthetic progress"));
    db.commit().await.unwrap();
    let stored: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT FROM llm_calls c WHERE deep_submission_id=$1
            AND to_jsonb(c)::text LIKE '%Synthetic progress%')
         OR EXISTS(SELECT FROM deep_events e WHERE submission_id=$1
            AND payload::text LIKE '%Synthetic progress%')
         OR EXISTS(SELECT FROM llm_inference_attempts a WHERE inference_id=$2
            AND to_jsonb(a)::text LIKE '%Synthetic progress%')",
    ).bind(deep.submission_id).bind(deep.lease_token).fetch_one(&pool).await.unwrap();
    assert!(!stored, "Deep thinking must stay out of SQL");
    assert_eq!(sqlx::query_scalar::<_, i64>(
        "SELECT count(*) FROM messenger_messages WHERE messenger_room_id=$1 AND direction='outbound'
         AND metadata->>'deep_submission'=$2",
    ).bind(room.id).bind(deep.submission_id.to_string()).fetch_one(&pool).await.unwrap(), 1);

    let physical: Vec<(Uuid, bool)> = sqlx::query_as(
        "SELECT id, inference_attempt_id IS NULL AND status='completed'
         FROM llm_calls WHERE deep_session_id=$1 AND deep_submission_id=$2 AND agent_id=$3 AND agent_run_id=$2",
    ).bind(deep.session_id).bind(deep.submission_id).bind(deep.agent_id).fetch_all(&pool).await.unwrap();
    assert_eq!(physical.len(), 1);
    assert!(physical[0].1);
    let logical = store.read(deep.lease_token).await.unwrap();
    assert_eq!(logical.status, InferenceState::Completed);
    let result = logical.attempts[0].result.as_ref().unwrap();
    assert_eq!(result["usage"]["input_tokens"], 11);
    assert_eq!(result["usage"]["output_tokens"], 4);
    assert_eq!(result["usage"]["requests"], 1);
    assert_eq!(result["metadata"]["llm_call_ids"], json!([physical[0].0]));
    assert!((logical.cost - 0.000034).abs() < 1e-10);
    let saved: Option<String> =
        sqlx::query_scalar("SELECT native_history FROM deep_sessions WHERE id = $1")
            .bind(deep.session_id)
            .fetch_one(&pool)
            .await
            .unwrap();
    let saved = saved.expect("first Claude reply must promote its encrypted session");
    assert!(!encryption.decrypt(&saved).unwrap().contains("Synthetic progress"));
    let first_tape = claude_history::History::read(
        &encryption,
        &saved,
        deep.session_id,
        room.agent_id,
        room.requester,
    )
    .unwrap()
    .tape
    .id;
    assert!(
        !logical.attempts[0]
            .result
            .as_ref()
            .unwrap()
            .to_string()
            .contains(&first_tape.to_string())
    );

    let (next, anchor) = room
        .deep_in_session(&pool, DeepDriver::ClaudeEmbedded, deep.session_id)
        .await;
    let mut request = room.request(next.origin(), next.submission_id, "conversation.deep");
    request.prompt = "Résume la réponse.".into();
    queue_deep_fixture(&pool, &store, &encryption, next.clone(), &request).await;
    assert_eq!(
        wait_deep_resolution(&pool, next.submission_id).await,
        ("completed".into(), None),
        "{:?}",
        store.read(next.lease_token).await.unwrap().attempts,
    );
    assert_eq!(calls.load(Ordering::SeqCst), 2);
    let (saved, link): (String, String) = sqlx::query_as(
        "SELECT s.native_history, m.reply_to FROM deep_sessions s
         JOIN deep_submissions d ON d.session_id = s.id
         JOIN messenger_messages m ON m.id = d.response_message_id WHERE d.id = $1",
    )
    .bind(next.submission_id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(link, anchor.to_string());
    assert_eq!(
        claude_history::History::read(
            &encryption,
            &saved,
            deep.session_id,
            room.agent_id,
            room.requester,
        )
        .unwrap()
        .tape
        .id,
        first_tape
    );
    assert_eq!(
        store.read(next.lease_token).await.unwrap().status,
        InferenceState::Completed
    );
    sqlx::query("UPDATE agents SET agent_driver='claude_embedded' WHERE id=$1")
        .bind(room.agent_id)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("UPDATE deep_sessions SET target=$2 WHERE id=$1")
        .bind(deep.session_id)
        .bind(super::super::deep_text_admission::native_target(
            room.agent_id,
            "claude_embedded",
        ))
        .execute(&pool)
        .await
        .unwrap();
    cancellation.cancel();
    for worker in workers {
        worker.await.unwrap();
    }
    let (withdrawn, _) = room
        .deep_in_session(&pool, DeepDriver::ClaudeEmbedded, deep.session_id)
        .await;
    let request = room.request(
        withdrawn.origin(),
        withdrawn.submission_id,
        "conversation.deep",
    );
    queue_deep_fixture(&pool, &store, &encryption, withdrawn.clone(), &request).await;
    sqlx::query(
        "UPDATE messenger_messages m SET deleted_at = clock_timestamp()
         FROM deep_submissions d WHERE d.id = $1 AND m.id = d.response_message_id",
    )
    .bind(deep.submission_id)
    .execute(&pool)
    .await
    .unwrap();
    let stop = CancellationToken::new();
    let worker = tokio::spawn(claude_queue::serve(
        pool.clone(),
        encryption.clone(),
        executor.clone(),
        stop.clone(),
    ));
    assert_eq!(
        wait_deep_resolution(&pool, withdrawn.submission_id).await,
        ("interrupted".into(), None)
    );
    stop.cancel();
    worker.await.unwrap();
    assert_eq!(calls.load(Ordering::SeqCst), 2);
    assert_eq!(
        store.read(withdrawn.lease_token).await.unwrap().status,
        InferenceState::Interrupted
    );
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
    recover_terminal(&pool, &store, Some(&encryption))
        .await
        .unwrap();

    let mut previous_session = deep.session_id;
    for stopped in [false, true] {
        sqlx::query("UPDATE deep_sessions SET closed_at = clock_timestamp() WHERE id = $1")
            .bind(previous_session)
            .execute(&pool)
            .await
            .unwrap();
        let (stale, _) = room.deep(&pool, DeepDriver::ClaudeEmbedded).await;
        let request = room.request(stale.origin(), stale.submission_id, "conversation.deep");
        queue_deep_fixture(&pool, &store, &encryption, stale.clone(), &request).await;
        sqlx::query(
            "UPDATE deep_submissions SET stop_requested = $2, lease_until =
                CASE WHEN $2 THEN lease_until ELSE clock_timestamp() - interval '1 second' END
             WHERE id = $1",
        )
        .bind(stale.submission_id)
        .bind(stopped)
        .execute(&pool)
        .await
        .unwrap();
        let stop = CancellationToken::new();
        let worker = tokio::spawn(claude_queue::serve(
            pool.clone(),
            encryption.clone(),
            executor.clone(),
            stop.clone(),
        ));
        let resolution = wait_deep_resolution(&pool, stale.submission_id).await;
        stop.cancel();
        worker.await.unwrap();
        assert_eq!(resolution, ("interrupted".into(), None));
        let stale_logical = store.read(stale.lease_token).await.unwrap();
        assert_eq!(stale_logical.status, InferenceState::Interrupted);
        assert_eq!(
            sqlx::query_scalar::<_, i64>(
                "SELECT count(*) FROM llm_calls WHERE deep_session_id=$1 AND deep_submission_id=$2",
            )
            .bind(stale.session_id)
            .bind(stale.submission_id)
            .fetch_one(&pool)
            .await
            .unwrap(),
            0
        );
        previous_session = stale.session_id;
    }
    sqlx::query("UPDATE llm_providers SET deleted_at = clock_timestamp() WHERE id = $1")
        .bind(room.provider_id)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(calls.load(Ordering::SeqCst), 2);
    server.abort();
    gateway.abort();
}

async fn queue_deep_fixture(
    pool: &PgPool,
    store: &InferenceStore,
    encryption: &Encryption,
    deep: DeepClaim,
    request: &InferenceRequest,
) {
    let mut transaction = pool.begin().await.unwrap();
    sqlx::query("UPDATE deep_sessions SET target = target || $2 WHERE id = $1")
        .bind(deep.session_id)
        .bind(json!({"metadata":{"rust_native_text":true}}))
        .execute(&mut *transaction)
        .await
        .unwrap();
    let expected = deep.lease_token;
    let id = enqueue_claude_deep(&mut transaction, store, deep, request, encryption)
        .await
        .unwrap();
    assert_eq!(id, expected);
    transaction.commit().await.unwrap();
}

async fn wait_deep_resolution(pool: &PgPool, submission: Uuid) -> (String, Option<Uuid>) {
    tokio::time::timeout(Duration::from_secs(30), async {
        loop {
            let result: (String, Option<Uuid>) =
                sqlx::query_as("SELECT state, lease_token FROM deep_submissions WHERE id = $1")
                    .bind(submission)
                    .fetch_one(pool)
                    .await
                    .unwrap();
            if result.0 != "running" {
                return result;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("Deep worker did not project a terminal state")
}

// Retain coverage for the directory-only SDK and durable approval protocol.
// The mixed-catalogue tests exercise the default profile reads alongside Ask.
async fn directory_only(pool: &PgPool, connection: i32) {
    sqlx::query(
        "INSERT INTO agent_skills(agent_id,skill_id,active)
         SELECT c.agent_id,s.id,false FROM connections c CROSS JOIN skills s
         WHERE c.id=$1 AND s.owner_agent_id IS NULL AND s.global_enabled",
    )
    .bind(connection)
    .execute(pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO public.connection_function_state(connection_id,function_name,enabled,state)
         VALUES($1,'agent_get',false,'disabled'),($1,'agent_team_list',false,'disabled')",
    )
    .bind(connection)
    .execute(pool)
    .await
    .unwrap();
}
