use std::time::Duration;

use axum::Router;
use sqlx::PgPool;

use super::*;
use crate::app::{chat::deep_router, llm::store::InferenceStore};

#[derive(sqlx::FromRow)]
struct Submission {
    id: Uuid,
    session_id: Uuid,
    state: String,
    lease_token: Option<Uuid>,
    response_message_id: Option<Uuid>,
}

#[tokio::test]
#[ignore = "requires the disposable PostgreSQL integration database after DbAdmin"]
async fn postgres_chat_deep_fifo_waits_for_durable_predecessors_and_skips_stopped_input() {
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
    let upstream = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let upstream_url = format!("http://{}/v1", upstream.local_addr().unwrap());
    let prompts = Arc::new(Mutex::new(Vec::new()));
    let release_first = Arc::new(Notify::new());
    let provider = Router::new()
        .route("/v1/chat/completions", post(model))
        .with_state((prompts.clone(), release_first.clone()));
    let provider = tokio::spawn(async move { axum::serve(upstream, provider).await.unwrap() });

    let room = Uuid::new_v4();
    let unique = room.simple();
    let (owner, email) = new_user(&pool, &format!("deep-fifo-{unique}")).await;
    let (agent, _, _, _) = create_room(&pool, room, owner, &upstream_url).await;
    sqlx::query(
        "UPDATE public.llm_profiles p SET text_standard_llm_id=text_low_llm_id
                 FROM public.agents a WHERE a.id=$1 AND a.profile_id=p.id",
    )
    .bind(agent)
    .execute(&pool)
    .await
    .unwrap();
    let role: i32 = sqlx::query_scalar("INSERT INTO public.roles(code) VALUES($1) RETURNING id")
        .bind(format!("deep-fifo-{unique}"))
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
    let server = routes().merge(deep_router::routes()).with_state(AppState {
        pool: pool.clone(),
        secure_cookies: false,
        encryption: Some(encryption.clone()),
        shutdown: shutdown.clone(),
    });
    let server = tokio::spawn(async move { axum::serve(listener, server).await.unwrap() });
    let transport = provider_transport().unwrap();
    let client = transport.inner().unwrap();
    let store = InferenceStore::new(pool.clone());

    let first = accepted(
        client,
        &messages,
        &bearer,
        "@deep Première question de la file.",
    )
    .await;
    let first = submission(&pool, &first.1).await;
    assert_eq!(first.state, "running");
    let first_worker = tokio::spawn({
        let pool = pool.clone();
        let store = store.clone();
        let encryption = encryption.clone();
        let shutdown = shutdown.clone();
        async move {
            worker::execute(
                first.lease_token.unwrap(),
                &store,
                &pool,
                Some(&encryption),
                &shutdown,
            )
            .await
            .unwrap();
        }
    });
    tokio::time::timeout(Duration::from_secs(8), async {
        while prompts.lock().unwrap().is_empty() {
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    })
    .await
    .unwrap();

    let (second_body, second_id) =
        accepted(client, &messages, &bearer, "Deuxième question de la file.").await;
    let (_, aborted_id) = accepted(
        client,
        &messages,
        &bearer,
        "Question annulée à ne pas envoyer.",
    )
    .await;
    let (_, third_id) =
        accepted(client, &messages, &bearer, "Troisième question de la file.").await;
    let replay = send(client, &messages, Some(&bearer), &second_body).await;
    assert_eq!(
        (replay.0, replay.1["id"].as_str()),
        (StatusCode::CREATED, Some(second_id.as_str()))
    );
    let second = submission(&pool, &second_id).await;
    let aborted = submission(&pool, &aborted_id).await;
    let third = submission(&pool, &third_id).await;
    for row in [&second, &aborted, &third] {
        assert_eq!(row.session_id, first.session_id);
        assert_eq!(row.state, "queued");
        assert!(row.lease_token.is_none());
    }
    for _ in 0..2 {
        let stop = client
            .post(format!("{deep}/{}/stop", aborted.id))
            .bearer_auth(&bearer)
            .send()
            .await
            .unwrap();
        assert_eq!(stop.status(), StatusCode::NO_CONTENT);
    }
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
    assert_eq!(states, ["running", "queued", "cancelled", "queued"]);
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
    tokio::time::timeout(Duration::from_secs(8), first_worker)
        .await
        .unwrap()
        .unwrap();
    let completed = sqlx::query_scalar::<_, Option<Uuid>>(
        "SELECT response_message_id FROM public.deep_submissions WHERE id=$1 AND state='completed'",
    )
    .bind(first.id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert!(completed.is_some());
    for (index, id, question) in [
        (1, &second_id, "Deuxième question de la file."),
        (2, &third_id, "Troisième question de la file."),
    ] {
        let (left, right) = tokio::join!(
            execution::recover_terminal(&pool, &store, Some(&encryption)),
            execution::recover_terminal(&pool, &store, Some(&encryption)),
        );
        left.unwrap();
        right.unwrap();
        let next = submission(&pool, id).await;
        assert_eq!(next.state, "running");
        assert_eq!(submission(&pool, &aborted_id).await.state, "cancelled");
        if index == 1 {
            assert_eq!(submission(&pool, &third_id).await.state, "queued");
        }
        worker::execute(
            next.lease_token.unwrap(),
            &store,
            &pool,
            Some(&encryption),
            &shutdown,
        )
        .await
        .unwrap();
        assert!(submission(&pool, id).await.response_message_id.is_some());
        let output = prompts.lock().unwrap();
        let sent = output[index]["messages"].as_array().unwrap();
        assert_eq!(sent.last().unwrap()["content"], question);
        assert_eq!(
            sent.iter()
                .filter(|message| message["role"] == "assistant"
                    && message["content"] == "Réponse synthétique")
                .count(),
            index
        );
        assert!(
            !output[index]
                .to_string()
                .contains("Question annulée à ne pas envoyer.")
        );
    }
    assert_eq!(prompts.lock().unwrap().len(), 3);

    // A Stop can retire the business lease of an expired submission before
    // its logical inference has acknowledged cancellation.
    let (_, expired_id) =
        accepted(client, &messages, &bearer, "Ancienne soumission expirée.").await;
    let expired = submission(&pool, &expired_id).await;
    let old = store
        .claim(expired.lease_token.unwrap())
        .await
        .unwrap()
        .unwrap();
    let (_, successor) =
        accepted(client, &messages, &bearer, "Question après l’arrêt expiré.").await;
    sqlx::query("UPDATE public.deep_submissions SET lease_until=clock_timestamp()-interval '1 second' WHERE id=$1")
        .bind(expired.id).execute(&pool).await.unwrap();
    let stop = client
        .post(format!("{deep}/{}/stop", expired.id))
        .bearer_auth(&bearer)
        .send()
        .await
        .unwrap();
    assert_eq!(stop.status(), StatusCode::NO_CONTENT);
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
    worker::execute(
        next.lease_token.unwrap(),
        &store,
        &pool,
        Some(&encryption),
        &shutdown,
    )
    .await
    .unwrap();
    assert!(
        submission(&pool, &successor)
            .await
            .response_message_id
            .is_some()
    );
    assert_eq!(prompts.lock().unwrap().len(), 4);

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
        "SELECT id,session_id,state,lease_token,response_message_id
         FROM public.deep_submissions WHERE message_id=$1",
    )
    .bind(Uuid::parse_str(input_id).unwrap())
    .fetch_one(pool)
    .await
    .unwrap()
}
