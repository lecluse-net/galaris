use std::time::Duration;

use axum::Router;
use sqlx::PgPool;

use super::*;
use crate::app::{
    chat::deep_router,
    inference::{embedded_anthropic, store::InferenceStore},
};

#[derive(sqlx::FromRow)]
struct Submission {
    id: Uuid,
    session_id: Uuid,
    state: String,
    stop_requested: bool,
    lease_token: Option<Uuid>,
    response_message_id: Option<Uuid>,
}

#[path = "deep_fifo_http/external.rs"]
mod external;
#[path = "deep_fifo_http/subscription.rs"]
mod subscription;

async fn test_pool() -> PgPool {
    let url = std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL").unwrap();
    let pool = PgPoolOptions::new()
        .max_connections(8)
        .connect(&url)
        .await
        .unwrap();
    assert_eq!(
        sqlx::query_scalar::<_, String>("SELECT current_database()")
            .fetch_one(&pool)
            .await
            .unwrap(),
        "rust_test",
    );
    pool
}

struct Chat {
    agent: i32,
    role: i32,
    encryption: Arc<Encryption>,
    shutdown: CancellationToken,
    bearer: String,
    messages: String,
    deep: String,
    server: tokio::task::JoinHandle<()>,
}

async fn setup(pool: PgPool, upstream_url: &str) -> Chat {
    let room = Uuid::new_v4();
    let unique = room.simple();
    let (owner, email) = new_user(&pool, &format!("deep-replacement-{unique}")).await;
    let (agent, _, _, _) = create_room(&pool, room, owner, upstream_url).await;
    sqlx::query(
        "UPDATE public.llm_profiles p SET text_standard_llm_id=text_low_llm_id
                 FROM public.agents a WHERE a.id=$1 AND a.profile_id=p.id",
    )
    .bind(agent)
    .execute(&pool)
    .await
    .unwrap();
    let role: i32 = sqlx::query_scalar("INSERT INTO public.roles(code) VALUES($1) RETURNING id")
        .bind(format!("deep-replacement-{unique}"))
        .fetch_one(&pool)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO public.role_privileges(role_id,privilege_id)
                 SELECT $1,id FROM public.privileges WHERE code IN ('CHAT_SEND','CHAT_ACCESS')",
    )
    .bind(role)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query("INSERT INTO public.assignments (user_id,role_id,is_default) VALUES($1,$2,true)")
        .bind(owner)
        .bind(role)
        .execute(&pool)
        .await
        .unwrap();
    let master = std::env::var("ENCRYPTION_MASTER_KEY")
        .unwrap_or_else(|_| "synthetic legacy master passphrase 01".into());
    let encryption = Arc::new(Encryption::from_master_key(Some(&master), false).unwrap());
    let key = params::auth_key(&pool, &encryption).await.unwrap();
    let bearer = token(owner, &email, role, &key);
    let shutdown = CancellationToken::new();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let room_url = format!(
        "http://{}/api/chat/rooms/{room}",
        listener.local_addr().unwrap()
    );
    let messages = format!("{room_url}/messages");
    let deep = format!("{room_url}/deep");
    let server = routes()
        .merge(deep_router::routes())
        .merge(embedded_anthropic::routes())
        .merge(crate::app::inference::inference_router::routes())
        .merge(crate::app::llm::profile_admin::routes())
        .with_state(AppState {
            pool: pool.clone(),
            secure_cookies: false,
            encryption: Some(encryption.clone()),
            shutdown: shutdown.clone(),
        });
    let server = tokio::spawn(async move {
        axum::serve(
            listener,
            server.into_make_service_with_connect_info::<std::net::SocketAddr>(),
        )
        .await
        .unwrap()
    });
    Chat {
        agent,
        role,
        encryption,
        shutdown,
        bearer,
        messages,
        deep,
        server,
    }
}

async fn reply(
    State((prompts, release)): State<(Arc<Mutex<Vec<Value>>>, Arc<Notify>)>,
    Json(request): Json<Value>,
) -> impl IntoResponse {
    let step = {
        let mut prompts = prompts.lock().unwrap();
        prompts.push(request);
        prompts.len() as u64
    };
    if step == 1 {
        release.notified().await;
    }
    embedded_anthropic::fixture::message(
        embedded_anthropic::fixture::EXECUTOR,
        step,
        json!({"type":"text","text":""}),
        json!({"type":"text_delta","text":"Réponse synthétique"}),
        "end_turn",
        (7, 3),
    )
}

#[tokio::test]
#[ignore = "requires synchronized disposable PostgreSQL and the pinned Claude Agent executable"]
async fn postgres_chat_deep_supersedes_unanswered_input_and_preserves_a_published_reply() {
    let pool = test_pool().await;
    crate::app::llm::fixture_catalog::with_catalog_slot(
        &pool,
        "anthropic-api",
        Box::pin(replace_unanswered(pool.clone())),
    )
    .await;
}

async fn replace_unanswered(pool: PgPool) {
    let upstream = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let upstream_url = format!("http://{}/v1", upstream.local_addr().unwrap());
    let prompts = Arc::new(Mutex::new(Vec::new()));
    let release_first = Arc::new(Notify::new());
    let provider = Router::new()
        .route("/v1/messages", post(reply))
        .route(
            "/v1/messages/count_tokens",
            post(|| async { Json(json!({"input_tokens":7})) }),
        )
        .with_state((prompts.clone(), release_first.clone()));
    let provider = tokio::spawn(async move { axum::serve(upstream, provider).await.unwrap() });

    let Chat {
        agent,
        encryption,
        shutdown,
        bearer,
        messages,
        deep,
        server,
        ..
    } = setup(pool.clone(), &upstream_url).await;
    let model = seed_deep_model(&pool, agent, &upstream_url, &encryption).await;
    embedded_anthropic::fixture::configure(&pool, model, None, &upstream_url, &encryption).await;
    let transport = provider_transport().unwrap();
    let client = transport.inner().unwrap();
    let store = InferenceStore::new(pool.clone());

    let (_, first_id) = accepted(
        client,
        &messages,
        &bearer,
        "@deep Première demande à remplacer.",
    )
    .await;
    let first = submission(&pool, &first_id).await;
    assert_eq!(first.state, "running");
    let first_worker = tokio::spawn({
        let pool = pool.clone();
        let endpoint = messages.clone();
        let encryption = encryption.clone();
        let shutdown = shutdown.clone();
        async move {
            execution::run_deep_fixture(
                &pool,
                &encryption,
                first.lease_token.unwrap(),
                &endpoint,
                shutdown,
            )
            .await;
        }
    });
    tokio::time::timeout(Duration::from_secs(25), async {
        while prompts.lock().unwrap().is_empty() {
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    })
    .await
    .unwrap();

    let (second_body, second_id) =
        accepted(client, &messages, &bearer, "Deuxième demande à remplacer.").await;
    let (_, aborted_id) =
        accepted(client, &messages, &bearer, "Troisième demande à remplacer.").await;
    let latest = "  Dernière demande.\n\n  Conserver cette indentation.  ";
    let (_, latest_id) = accepted(client, &messages, &bearer, latest).await;
    let replay = send(client, &messages, Some(&bearer), &second_body).await;
    assert_eq!(
        (replay.0, replay.1["id"].as_str()),
        (StatusCode::CREATED, Some(second_id.as_str()))
    );
    let second = submission(&pool, &second_id).await;
    let aborted = submission(&pool, &aborted_id).await;
    let queued = submission(&pool, &latest_id).await;
    for row in [&second, &aborted] {
        assert_eq!(row.session_id, first.session_id);
        assert_eq!(row.state, "cancelled");
        assert!(row.lease_token.is_none());
    }
    assert_eq!(queued.session_id, first.session_id);
    assert_eq!(queued.state, "queued");
    assert!(queued.lease_token.is_none());
    assert!(submission(&pool, &first_id).await.stop_requested);
    let page = client
        .get(&deep)
        .bearer_auth(&bearer)
        .send()
        .await
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    let states = page["submissions"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| row["state"].as_str().unwrap())
        .collect::<Vec<_>>();
    assert_eq!(states, ["running", "cancelled", "cancelled", "queued"]);
    execution::recover_terminal(&pool, &store, Some(&encryption))
        .await
        .unwrap();
    let overlaps: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM public.deep_submissions WHERE session_id=$1 AND lease_token IS NOT NULL",
    ).bind(first.session_id).fetch_one(&pool).await.unwrap();
    assert_eq!(overlaps, 1);
    let reservations: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM public.llm_inferences WHERE request#>>'{origin,session_id}'=$1",
    )
    .bind(first.session_id.to_string())
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(reservations, 1);
    assert_eq!(prompts.lock().unwrap().len(), 1);

    release_first.notify_one();
    tokio::time::timeout(Duration::from_secs(25), first_worker)
        .await
        .unwrap()
        .unwrap();
    let interrupted = submission(&pool, &first_id).await;
    assert_eq!(interrupted.state, "interrupted");
    assert!(interrupted.response_message_id.is_none());
    let (left, right) = tokio::join!(
        execution::recover_terminal(&pool, &store, Some(&encryption)),
        execution::recover_terminal(&pool, &store, Some(&encryption)),
    );
    left.unwrap();
    right.unwrap();
    let next = submission(&pool, &latest_id).await;
    assert_eq!(next.state, "running");
    execution::run_deep_fixture(
        &pool,
        &encryption,
        next.lease_token.unwrap(),
        &messages,
        shutdown.clone(),
    )
    .await;
    let published = submission(&pool, &latest_id).await.response_message_id;
    assert!(published.is_some());
    {
        let output = prompts.lock().unwrap();
        assert_eq!(output.len(), 2);
        // Claude Code may append environment blocks after the user's text.
        let messages = output[1]["messages"].as_array().unwrap();
        let content = &messages.iter().rev().find(|m| m["role"] == "user").unwrap()["content"];
        assert!(content == latest || content.as_array().is_some_and(|blocks| {
            blocks.iter().any(|block| block["type"] == "text" && block["text"] == latest)
        }), "{content}");
        assert!(!output[1].to_string().contains("demande à remplacer"));
    }

    // An expired business lease does not let the next inference bypass the
    // previous execution's terminal acknowledgement.
    let (_, expired_id) =
        accepted(client, &messages, &bearer, "Ancienne soumission expirée.").await;
    let expired = submission(&pool, &expired_id).await;
    let old = store
        .claim(expired.lease_token.unwrap())
        .await
        .unwrap()
        .unwrap();
    sqlx::query("UPDATE public.deep_submissions SET lease_until=clock_timestamp()-interval '1 second' WHERE id=$1")
        .bind(expired.id).execute(&pool).await.unwrap();
    let (_, successor) =
        accepted(client, &messages, &bearer, "Question après l’arrêt expiré.").await;
    assert_eq!(submission(&pool, &expired_id).await.state, "interrupted");
    execution::recover_terminal(&pool, &store, Some(&encryption))
        .await
        .unwrap();
    assert!(submission(&pool, &successor).await.lease_token.is_none());
    let old_request: InferenceRequest = serde_json::from_value(old.request).unwrap();
    let mut cancelled = AIResult::new(&old_request);
    cancelled.fail(InferenceError::Cancelled);
    store.finish(&old.lease, &cancelled, false).await.unwrap();
    execution::recover_terminal(&pool, &store, Some(&encryption))
        .await
        .unwrap();
    let next = submission(&pool, &successor).await;
    assert_eq!(next.state, "running");
    execution::run_deep_fixture(
        &pool,
        &encryption,
        next.lease_token.unwrap(),
        &messages,
        shutdown,
    )
    .await;
    assert!(
        submission(&pool, &successor)
            .await
            .response_message_id
            .is_some()
    );
    assert_eq!(
        submission(&pool, &latest_id).await.response_message_id,
        published
    );
    let output = prompts.lock().unwrap();
    assert_eq!(output.len(), 3);
    assert!(
        output[2]["messages"]
            .as_array()
            .unwrap()
            .iter()
            .any(|message| message["role"] == "assistant"
                && embedded_anthropic::fixture::prompt(&message["content"])
                    == "Réponse synthétique")
    );

    server.abort();
    provider.abort();
}

async fn accepted(
    client: &reqwest::Client,
    messages: &str,
    bearer: &str,
    text: &str,
) -> (Value, String) {
    let body = json!({"client_message_id":Uuid::new_v4(),"text":text});
    let (status, response) = send(client, messages, Some(bearer), &body).await;
    assert_eq!(status, StatusCode::CREATED, "{response:?}");
    (body, response["id"].as_str().unwrap().to_owned())
}

async fn submission(pool: &PgPool, input_id: &str) -> Submission {
    sqlx::query_as(
        "SELECT id,session_id,state,stop_requested,lease_token,response_message_id
         FROM public.deep_submissions WHERE message_id=$1",
    )
    .bind(Uuid::parse_str(input_id).unwrap())
    .fetch_one(pool)
    .await
    .unwrap()
}
