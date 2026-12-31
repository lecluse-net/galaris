use super::*;

use tokio::sync::mpsc;

const PRIMARY: &str = "chat-fixture-model";
const SECONDARY: &str = "chat-fallback-model";
const REPLY: &str = "Synthetic fallback answer";

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Scenario {
    Eligible,
    InvalidRequest,
    DialogueRevoked,
    BudgetExhausted,
}

struct Provider {
    send: mpsc::UnboundedSender<String>,
    release: Notify,
    primary_status: StatusCode,
}

async fn provider(State(provider): State<Arc<Provider>>, Json(body): Json<Value>) -> Response {
    let model = body["model"].as_str().unwrap();
    assert_eq!(body["stream"], true);
    provider.send.send(model.to_owned()).unwrap();
    if model == PRIMARY {
        provider.release.notified().await;
        return (
            provider.primary_status,
            Json(json!({"error":{"message":"Synthetic rejection"}})),
        )
            .into_response();
    }
    assert_eq!(model, SECONDARY);
    let packet = json!({
        "id":"chatcmpl-parity-answer", "object":"chat.completion.chunk", "created":1, "model":model,
        "choices":[{"index":0,"delta":{"content":REPLY},"finish_reason":"stop"}],
        "usage":{"prompt_tokens":9,"completion_tokens":3,"total_tokens":12},
    });
    (
        [("content-type", "text/event-stream")],
        format!("data: {packet}\n\ndata: [DONE]\n\n"),
    )
        .into_response()
}

#[derive(sqlx::FromRow)]
struct Call {
    status: String,
    llm_id: i32,
    run_id: Uuid,
    round_id: Uuid,
    agent_id: i32,
    requester_user_id: i32,
    user_id: i32,
    fallback_profile_id: Option<i32>,
    fallback_from_llm_id: Option<i32>,
    work_id: Option<Uuid>,
    deep_submission_id: Option<Uuid>,
    cost: f64,
}

#[tokio::test]
#[ignore = "requires the disposable PostgreSQL integration database after DbAdmin"]
async fn postgres_chat_text_profile_fallback_preserves_live_rights_quota_and_attribution() {
    let url = std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL").unwrap();
    let pool = PgPoolOptions::new()
        .max_connections(6)
        .connect(&url)
        .await
        .unwrap();
    assert_eq!(
        sqlx::query_scalar::<_, String>("SELECT current_database()")
            .fetch_one(&pool)
            .await
            .unwrap(),
        "rust_test"
    );
    let old_limit = sqlx::query_scalar::<_, Option<String>>(
        "SELECT value FROM params WHERE name='WORK_AGENT_MAX_REQUESTS'",
    )
    .fetch_optional(&pool)
    .await
    .unwrap();
    sqlx::query("INSERT INTO params(name,value) VALUES ('WORK_AGENT_MAX_REQUESTS','1') ON CONFLICT(name) DO UPDATE SET value=excluded.value").execute(&pool).await.unwrap();
    let salt = Uuid::new_v4().simple().to_string();
    let role: i32 = sqlx::query_scalar("INSERT INTO roles(code) VALUES($1) RETURNING id")
        .bind(format!("chat-profile-fallback-{salt}"))
        .fetch_one(&pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO role_privileges (role_id,privilege_id) SELECT $1,id FROM privileges WHERE code IN ('CHAT_SEND','CHAT_ACCESS')")
        .bind(role).execute(&pool).await.unwrap();
    let (stranger, stranger_email) =
        new_user(&pool, &format!("chat-profile-stranger-{salt}")).await;
    sqlx::query("INSERT INTO assignments (user_id,role_id,is_default) VALUES ($1,$2,true)")
        .bind(stranger)
        .bind(role)
        .execute(&pool)
        .await
        .unwrap();
    let master = std::env::var("ENCRYPTION_MASTER_KEY")
        .unwrap_or_else(|_| "synthetic legacy master passphrase 01".into());
    let encryption = Arc::new(Encryption::from_master_key(Some(&master), false).unwrap());
    let auth_key = params::auth_key(&pool, &encryption).await.unwrap();
    let stranger_token = token(stranger, &stranger_email, role, &auth_key);
    let client = provider_transport().unwrap();
    let client = client.inner().unwrap();
    let shutdown = CancellationToken::new();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let router = routes().with_state(AppState {
        pool: pool.clone(),
        secure_cookies: false,
        encryption: Some(encryption.clone()),
        shutdown: shutdown.clone(),
    });
    let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });

    for scenario in [
        Scenario::Eligible,
        Scenario::InvalidRequest,
        Scenario::DialogueRevoked,
        Scenario::BudgetExhausted,
    ] {
        let upstream_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let upstream_url = format!("http://{}/v1", upstream_listener.local_addr().unwrap());
        let (send_model, mut models) = mpsc::unbounded_channel();
        let fixture = Arc::new(Provider {
            send: send_model,
            release: Notify::new(),
            primary_status: if scenario == Scenario::InvalidRequest {
                StatusCode::UNPROCESSABLE_ENTITY
            } else {
                StatusCode::TOO_MANY_REQUESTS
            },
        });
        let upstream_routes = Router::new()
            .route("/v1/chat/completions", post(provider))
            .with_state(fixture.clone());
        let upstream = tokio::spawn(async move {
            axum::serve(upstream_listener, upstream_routes)
                .await
                .unwrap()
        });
        let unique = Uuid::new_v4().simple().to_string();
        let (requester, email) = new_user(&pool, &format!("chat-profile-owner-{unique}")).await;
        sqlx::query("INSERT INTO assignments (user_id,role_id,is_default) VALUES ($1,$2,true)")
            .bind(requester)
            .bind(role)
            .execute(&pool)
            .await
            .unwrap();
        let room = Uuid::new_v4();
        let (agent, _, _, sender) = create_room(&pool, room, requester, &upstream_url).await;
        let (primary, provider_id): (i32, i32) = sqlx::query_as(
            "SELECT m.id,m.llm_provider_id FROM agents a JOIN llm_profiles p ON p.id=a.profile_id
             JOIN llms m ON m.id=p.text_low_llm_id WHERE a.id=$1",
        )
        .bind(agent)
        .fetch_one(&pool)
        .await
        .unwrap();
        let secondary: i32 = sqlx::query_scalar(
            "INSERT INTO llms (llm_provider_id,code,llm_name,label,cost_per_input_token,cost_per_output_token)
             VALUES($1,$2,$3,'Synthetic alternate',2,5) RETURNING id",
        ).bind(provider_id).bind(format!("chat-fallback-model-{unique}")).bind(SECONDARY).fetch_one(&pool).await.unwrap();
        let profile: i32 = sqlx::query_scalar(
            "INSERT INTO llm_profiles (code,label,created_at,updated_at,text_low_llm_id)
             VALUES($1,'Synthetic alternate profile',now(),now(),$2) RETURNING id",
        )
        .bind(format!("chat-fallback-profile-{unique}"))
        .bind(secondary)
        .fetch_one(&pool)
        .await
        .unwrap();
        sqlx::query("UPDATE agents SET fallback_profile_id=$2 WHERE id=$1")
            .bind(agent)
            .bind(profile)
            .execute(&pool)
            .await
            .unwrap();
        let endpoint = format!("{base}/api/chat/rooms/{room}/messages");
        let body = json!({"client_message_id":Uuid::new_v4(),"text":"Synthetic profile selection", "expected_deep":false});
        let bearer = token(requester, &email, role, &auth_key);
        if scenario == Scenario::Eligible {
            // Neither the standard tier nor a fallback profile fills an empty Chat tier.
            sqlx::query("UPDATE llm_profiles p SET text_standard_llm_id=p.text_low_llm_id,
                text_low_llm_id=NULL FROM agents a WHERE a.id=$1 AND a.profile_id=p.id")
                .bind(agent).execute(&pool).await.unwrap();
            assert_eq!(
                send(client, &endpoint, Some(&stranger_token), &body).await.0,
                StatusCode::FORBIDDEN
            );
            let (status, error) = send(client, &endpoint, Some(&bearer), &body).await;
            assert_eq!(status, StatusCode::CONFLICT);
            assert_eq!(error["code"], "chat_low_model_unavailable", "{error}");
            assert!(error["detail"].as_str().unwrap().contains("Low text"));
            assert!(!sqlx::query_scalar::<_, bool>(
                "SELECT EXISTS(SELECT FROM messenger_messages WHERE messenger_room_id=$1)
                    OR EXISTS(SELECT FROM conversation_rounds WHERE room_id=$1)",
            ).bind(room).fetch_one(&pool).await.unwrap());
            assert!(models.is_empty());
            sqlx::query("UPDATE llm_profiles p SET text_low_llm_id=p.text_standard_llm_id,
                text_standard_llm_id=NULL FROM agents a WHERE a.id=$1 AND a.profile_id=p.id")
                .bind(agent).execute(&pool).await.unwrap();
            // A conflicting link is never a historical unlinked Chat owner.
            sqlx::query("UPDATE messenger_users SET galaris_user_id=$2 WHERE id=$1")
                .bind(sender).bind(stranger).execute(&pool).await.unwrap();
            assert_eq!(
                send(client, &endpoint, Some(&bearer), &body).await.0,
                StatusCode::FORBIDDEN
            );
            sqlx::query("UPDATE messenger_users SET galaris_user_id=NULL WHERE id=$1")
                .bind(sender).execute(&pool).await.unwrap();
        }
        assert_eq!(
            send(client, &endpoint, Some(&stranger_token), &body)
                .await
                .0,
            StatusCode::FORBIDDEN
        );
        let (status, response) = send(client, &endpoint, Some(&bearer), &body).await;
        assert_eq!(status, StatusCode::CREATED, "{response:?}");
        assert_eq!(
            sqlx::query_scalar::<_, Option<i32>>("SELECT galaris_user_id FROM messenger_users WHERE id=$1")
                .bind(sender).fetch_one(&pool).await.unwrap(),
            Some(requester)
        );
        let (round, inference_id) = queued(&pool, room).await;
        let running = {
            let pool = pool.clone();
            let encryption = encryption.clone();
            let shutdown = shutdown.clone();
            tokio::spawn(async move {
                worker::execute(
                    inference_id,
                    &InferenceStore::new(pool.clone()),
                    &pool,
                    Some(&encryption),
                    &shutdown,
                )
                .await
                .unwrap();
            })
        };
        assert_eq!(
            tokio::time::timeout(std::time::Duration::from_secs(8), models.recv())
                .await
                .unwrap()
                .as_deref(),
            Some(PRIMARY)
        );
        match scenario {
            Scenario::DialogueRevoked => {
                sqlx::query("UPDATE agents SET user_id=$2 WHERE id=$1")
                    .bind(agent)
                    .bind(stranger)
                    .execute(&pool)
                    .await
                    .unwrap();
            }
            Scenario::BudgetExhausted => {
                sqlx::query(
                    "INSERT INTO llm_user_budgets(user_id, monthly_limit) VALUES($1,0)
                     ON CONFLICT (user_id) DO UPDATE SET monthly_limit=0",
                )
                .bind(requester)
                .execute(&pool)
                .await
                .unwrap();
            }
            _ => {}
        }
        fixture.release.notify_one();
        tokio::time::timeout(std::time::Duration::from_secs(8), running)
            .await
            .unwrap()
            .unwrap();
        let calls: Vec<Call> = sqlx::query_as(
            "SELECT c.status::text,c.llm_id,c.agent_run_id AS run_id,c.conversation_round_id AS round_id,
                    c.agent_id,c.requester_user_id,c.user_id,c.fallback_profile_id,c.fallback_from_llm_id,
                    c.work_id,c.deep_submission_id,c.cost::double precision AS cost
             FROM llm_calls c JOIN llm_inference_attempts a ON a.id=c.inference_attempt_id
             WHERE a.inference_id=$1 AND c.purpose='conversation.text' ORDER BY c.started_at,c.id",
        ).bind(inference_id).fetch_all(&pool).await.unwrap();
        for call in &calls {
            assert_eq!(
                (call.agent_id, call.requester_user_id, call.user_id),
                (agent, requester, requester)
            );
            assert_eq!((call.run_id, call.round_id), (round, round));
            assert_eq!((call.work_id, call.deep_submission_id), (None, None));
        }
        assert_eq!(
            (
                calls[0].status.as_str(),
                calls[0].llm_id,
                calls[0].fallback_from_llm_id
            ),
            ("failed", primary, None)
        );
        let outputs = sqlx::query_scalar::<_, String>(
            "SELECT m.text FROM messenger_messages m JOIN conversation_round_messages r ON r.message_id=m.id
             WHERE r.round_id=$1 AND r.role='output'",
        ).bind(round).fetch_all(&pool).await.unwrap();
        if scenario == Scenario::Eligible {
            assert_eq!(models.try_recv().unwrap(), SECONDARY);
            assert_eq!(calls.len(), 2);
            assert_eq!(calls[0].fallback_profile_id, Some(profile));
            let answer = &calls[1];
            assert_eq!(
                (answer.status.as_str(), answer.llm_id),
                ("completed", secondary)
            );
            assert_eq!(
                (answer.fallback_profile_id, answer.fallback_from_llm_id),
                (Some(profile), Some(primary))
            );
            assert!(answer.cost > 0.0);
            let (status, result): (String, Value) = sqlx::query_as(
                "SELECT status::text,execution_result FROM conversation_rounds WHERE id=$1",
            )
            .bind(round)
            .fetch_one(&pool)
            .await
            .unwrap();
            assert_eq!(status, "SUCCEEDED");
            assert_eq!(outputs, [REPLY]);
            assert_eq!(result["metadata"]["profile_fallback_used"], true);
            assert_eq!(result["usage"]["requests"], 2);
            assert!(
                (result["cost"].as_f64().unwrap()
                    - calls.iter().map(|call| call.cost).sum::<f64>())
                .abs()
                    < 1e-10
            );
            let mut connection = pool.begin().await.unwrap();
            let origin =
                crate::app::inference::contracts::InferenceOrigin::Conversation { round_id: round };
            crate::app::inference::embedded_limit::enforce(
                &mut connection,
                round,
                agent,
                origin,
                "conversation.text",
                Some(2),
            )
            .await
            .unwrap();
            connection.rollback().await.unwrap();
        } else {
            assert_eq!(calls.len(), 1, "{scenario:?}");
            assert!(outputs.is_empty(), "{scenario:?}");
        }
        assert!(models.try_recv().is_err(), "{scenario:?}");
        upstream.abort();
    }
    server.abort();
    match old_limit {
        Some(value) => {
            sqlx::query("UPDATE params SET value=$1 WHERE name='WORK_AGENT_MAX_REQUESTS'")
                .bind(value)
                .execute(&pool)
                .await
                .unwrap();
        }
        None => {
            sqlx::query("DELETE FROM params WHERE name='WORK_AGENT_MAX_REQUESTS'")
                .execute(&pool)
                .await
                .unwrap();
        }
    }
}
