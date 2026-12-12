use std::{convert::Infallible, sync::Mutex};

use axum::{body::Body, http::StatusCode, response::Response};
use futures_util::FutureExt;
use reqwest::{Client, Url};
use tokio::sync::Notify;

use super::{
    legacy_archive::{chat, configure_chat},
    *,
};
use crate::app::{
    chat::{deep_router, history_router, message_router},
    llm::rig::provider_transport,
};

const ORIGINAL: &str = "Question synthétique interrompue.";
const NEXT_INPUT: &str = "Question synthétique suivante.";
const REDIRECT: &str = "Demande synthétique de réorientation.";
const REPLACEMENT: &str = "Réponse synthétique réorientée.";
const FOLLOWUP: &str = "Réponse synthétique suivante.";
const EARLIER: &str = "Un échange synthétique déjà terminé.";
const EARLIER_REPLY: &str = "Réponse synthétique déjà terminée.";
const AFTER_WITHDRAWAL: &str = "Nouvelle question après le retrait.";
const FIRST_FRAGMENT: &str = "Fragment synthétique ";
const SECOND_FRAGMENT: &str = "avant interruption.";

#[derive(Default)]
struct Provider {
    seen: Mutex<Vec<Value>>,
    started: Notify,
}

async fn wait_completed(pool: &PgPool, submission: Uuid) {
    tokio::time::timeout(Duration::from_secs(20), async {
        loop {
            let state: String =
                sqlx::query_scalar("SELECT state FROM deep_submissions WHERE id=$1")
                    .bind(submission)
                    .fetch_one(pool)
                    .await
                    .unwrap();
            if state == "completed" {
                break;
            }
            assert!(matches!(state.as_str(), "queued" | "running"), "{state}");
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    })
    .await
    .expect("the Deep turn should publish");
}

async fn answer(State(provider): State<Arc<Provider>>, Json(request): Json<Value>) -> Response {
    let order = {
        let mut seen = provider.seen.lock().unwrap();
        seen.push(request);
        seen.len()
    };
    let text = match order {
        1 => EARLIER_REPLY,
        2 => FIRST_FRAGMENT,
        3 => REPLACEMENT,
        _ => FOLLOWUP,
    };
    let mut frames = vec![
        json!({"type":"message_start","message":{"type":"message","id":format!("msg_steer_fixture_{order}"),
            "role":"assistant","model":"fixture-model","content":[],"stop_reason":null,"stop_sequence":null,
            "usage":{"input_tokens":11,"output_tokens":0}}}),
        json!({"type":"content_block_start","index":0,"content_block":{"type":"text","text":""}}),
        json!({"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":text}}),
    ];
    if order == 2 {
        frames.push(json!({"type":"content_block_delta","index":0,
            "delta":{"type":"text_delta","text":SECOND_FRAGMENT}}));
    }
    if order != 2 {
        frames.extend([
            json!({"type":"content_block_stop","index":0}),
            json!({"type":"message_delta","delta":{"stop_reason":"end_turn","stop_sequence":null},"usage":{"output_tokens":4}}),
            json!({"type":"message_stop"}),
        ]);
    }
    let body: String = frames
        .iter()
        .map(|event| {
            format!(
                "event: {}\ndata: {event}\n\n",
                event["type"].as_str().unwrap()
            )
        })
        .collect();
    let content_type = [("content-type", "text/event-stream")];
    if order == 2 {
        return (
            content_type,
            Body::from_stream(async_stream::stream! {
                yield Ok::<_, Infallible>(body);
                provider.started.notify_one();
                std::future::pending::<()>().await;
            }),
        )
            .into_response();
    }
    (content_type, body).into_response()
}

async fn deep_events(client: &Client, url: &str, token: &str, after: i64) -> Vec<Value> {
    client
        .get(format!("{url}?after={after}"))
        .bearer_auth(token)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap()
}

#[tokio::test]
#[ignore = "requires synchronized disposable PostgreSQL and the pinned Claude Agent executable"]
async fn postgres_agent_official_claude_deep_steers_before_an_ordinary_followup() {
    let pool = test_pool().await;
    let master = std::env::var("ENCRYPTION_MASTER_KEY")
        .unwrap_or_else(|_| "synthetic legacy master passphrase 01".into());
    let encryption = Arc::new(Encryption::from_master_key(Some(&master), false).unwrap());
    let provider = Arc::new(Provider::default());
    let upstream_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let upstream_url = format!("http://{}/v1", upstream_listener.local_addr().unwrap());
    let upstream = Router::new()
        .route("/v1/messages", post(answer))
        .route(
            "/v1/messages/count_tokens",
            post(|| async { Json(json!({"input_tokens":11})) }),
        )
        .with_state(provider.clone());
    let upstream =
        tokio::spawn(async move { axum::serve(upstream_listener, upstream).await.unwrap() });
    let room = Room::create(&pool, &upstream_url).await;
    let token = configure_chat(&pool, &room, &encryption).await;

    let cancellation = CancellationToken::new();
    let root = Scratch::new();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let web = format!("http://{}", listener.local_addr().unwrap());
    let http = embedded_anthropic::routes()
        .merge(message_router::routes())
        .merge(history_router::routes())
        .merge(deep_router::routes())
        .with_state(AppState {
            pool: pool.clone(),
            secure_cookies: false,
            encryption: Some(encryption.clone()),
            shutdown: cancellation.clone(),
        });
    let server = tokio::spawn(async move {
        axum::serve(
            listener,
            http.into_make_service_with_connect_info::<SocketAddr>(),
        )
        .await
        .unwrap();
    });
    let binary = std::env::var_os("GALARIS_TEST_CLAUDE_CLI").expect("set the bundled CLI path");
    let executor = Arc::new(
        ClaudeExecution::configured(pool.clone(), encryption.clone()).with_test_runtime(
            binary.into(),
            root.path().to_owned(),
            Url::parse(&format!("{web}/api/llm/anthropic")).unwrap(),
        ),
    );
    let worker_handles = [
        tokio::spawn(claude_queue::serve(
            pool.clone(),
            encryption.clone(),
            executor,
            cancellation.clone(),
        )),
        tokio::spawn(worker::serve(
            pool.clone(),
            Some(encryption.clone()),
            cancellation.clone(),
        )),
    ];
    let transport = provider_transport().unwrap();
    let client = transport.inner().unwrap();
    let base = format!("{web}/api/chat/rooms/{}", room.id);
    let endpoint = format!("{base}/messages");
    let tested = std::panic::AssertUnwindSafe(async {
        let (session, earlier) = chat(client, &pool, &endpoint, &token, EARLIER).await;
        wait_completed(&pool, earlier).await;
        let saved: bool = sqlx::query_scalar("SELECT native_history IS NOT NULL FROM deep_sessions WHERE id=$1")
            .bind(session).fetch_one(&pool).await.unwrap();
        assert!(saved, "the redirect must replace a turn with an existing tape");
        let (live_session, original) = chat(client, &pool, &endpoint, &token, ORIGINAL).await;
        assert_eq!(live_session, session);
        tokio::time::timeout(Duration::from_secs(20), provider.started.notified()).await.unwrap();
        let original_events = format!("{base}/deep/{original}/events");
        let streamed = tokio::time::timeout(Duration::from_secs(4), async {
            loop {
                let events = deep_events(client, &original_events, &token, 0).await;
                if events.len() >= 2 {
                    break events;
                }
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
        }).await.expect("partial text must reach the Chat cursor while the model is paused");
        assert_eq!(streamed, [
            json!({"sequence":1,"kind":"text","payload":{"content":FIRST_FRAGMENT}}),
            json!({"sequence":2,"kind":"text","payload":{"content":SECOND_FRAGMENT}}),
        ]);
        assert_eq!(deep_events(client, &original_events, &token, 1).await, streamed[1..]);
        let live: Value = client.get(format!("{base}/deep")).bearer_auth(&token).send()
            .await.unwrap().error_for_status().unwrap().json().await.unwrap();
        assert_eq!(live["submissions"][0]["can_steer"], false);
        assert_eq!(live["submissions"][1]["id"], json!(original));
        assert_eq!(live["submissions"][1]["sequence"], 2);
        assert!(live["submissions"][1]["response_message_id"].is_null());
        assert_eq!(live["submissions"][1]["can_steer"], true);
        let key = Uuid::new_v4();
        let body = json!({"client_message_id":key,"text":format!("@steer {REDIRECT}"),"text_format":"composer"});
        let send = || client.post(&endpoint).bearer_auth(&token).json(&body).send();
        let created = send().await.unwrap();
        let status = created.status();
        let receipt: Value = created.json().await.unwrap();
        assert_eq!(status, StatusCode::CREATED, "{receipt}");
        let replay = send().await.unwrap();
        assert_eq!(replay.status(), StatusCode::CREATED);
        assert_eq!(replay.json::<Value>().await.unwrap(), receipt);
        let message: Uuid = serde_json::from_value(receipt["id"].clone()).unwrap();
        let (redirect, prior): (Uuid, Uuid) = sqlx::query_as(
            "SELECT id,redirects_submission_id FROM public.deep_submissions WHERE session_id=$1 AND message_id=$2",
        ).bind(session).bind(message).fetch_one(&pool).await.unwrap();
        assert_eq!(prior, original);

        // Decision 0333: ordinary input supersedes unanswered submissions.
        // Steer the live turn first, then confirm that the next ordinary
        // request sees the committed replacement and keeps its own answer.
        wait_completed(&pool, redirect).await;
        let (next_session, next) = chat(client, &pool, &endpoint, &token, NEXT_INPUT).await;
        assert_eq!(next_session, session);

        let settled = tokio::time::timeout(Duration::from_secs(40), async {
            loop {
                let turns: Vec<(Uuid,String,Option<String>)> = sqlx::query_as(
                    "SELECT d.id,d.state,m.text FROM public.deep_submissions d
                     LEFT JOIN public.messenger_messages m ON d.response_message_id=m.id
                     WHERE d.session_id=$1 ORDER BY d.created_at,d.id",
                ).bind(session).fetch_all(&pool).await.unwrap();
                if turns.iter().all(|(_,state,_)| !matches!(state.as_str(), "queued" | "running")) {
                    break turns;
                }
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        }).await.expect("Claude Deep steering should settle all four submissions");
        assert_eq!(settled, [
            (earlier, "completed".into(), Some(EARLIER_REPLY.into())),
            (original, "interrupted".into(), None),
            (redirect, "completed".into(), Some(REPLACEMENT.into())),
            (next, "completed".into(), Some(FOLLOWUP.into())),
        ]);
        assert_eq!(deep_events(client, &original_events, &token, 0).await, streamed);
        assert!(deep_events(client, &original_events, &token, 2).await.is_empty());
        let replacement_events = format!("{base}/deep/{redirect}/events");
        let replacement_stream = deep_events(client, &replacement_events, &token, 0).await;
        assert_eq!(replacement_stream, [
            json!({"sequence":1,"kind":"text","payload":{"content":REPLACEMENT}}),
        ]);
        let requests = provider.seen.lock().unwrap().clone();
        assert_eq!(requests.len(), 4);
        let first = requests[1]["messages"].to_string();
        let second = requests[2]["messages"].to_string();
        let third = requests[3]["messages"].to_string();
        assert!(first.contains(ORIGINAL));
        assert!(second.contains(ORIGINAL) && second.contains(REDIRECT) && second.contains(EARLIER_REPLY));
        assert!(!second.contains(NEXT_INPUT) && !second.contains("@steer"));
        assert!(third.contains(NEXT_INPUT) && third.contains(REPLACEMENT));
        assert!(!third.contains(ORIGINAL), "the interrupted input is scoped to its replacement");

        let fork = client.post(format!("{base}/deep/{redirect}/fork")).bearer_auth(&token).send().await.unwrap();
        let status = fork.status();
        let fork: Value = fork.json().await.unwrap();
        assert_eq!(status, StatusCode::CREATED, "{fork}");
        let fork_id: Uuid = serde_json::from_value(fork["id"].clone()).unwrap();
        let history: Value = client.get(format!("{web}/api/chat/rooms/{fork_id}/messages"))
            .bearer_auth(&token).send().await.unwrap().error_for_status().unwrap().json().await.unwrap();
        let journal = history["items"].to_string();
        assert!(journal.contains(ORIGINAL) && journal.contains(REDIRECT) && journal.contains(REPLACEMENT));
        assert!(!journal.contains(NEXT_INPUT) && !journal.contains(FOLLOWUP));

        sqlx::query("UPDATE messenger_messages SET deleted_at=clock_timestamp()
                     WHERE id=(SELECT message_id FROM deep_submissions WHERE id=$1)")
            .bind(original).execute(&pool).await.unwrap();
        let (_, new_turn) = chat(client, &pool, &endpoint, &token, AFTER_WITHDRAWAL).await;
        wait_completed(&pool, new_turn).await;
        let requests = provider.seen.lock().unwrap();
        assert_eq!(requests.len(), 5);
        let after = requests[4]["messages"].to_string();
        assert!(after.contains(REPLACEMENT) && after.contains(AFTER_WITHDRAWAL));
        assert!(!after.contains(ORIGINAL));
    }).catch_unwind().await;
    cancellation.cancel();
    for handle in worker_handles {
        handle.await.unwrap();
    }
    upstream.abort();
    server.abort();
    sqlx::query("UPDATE public.llm_providers SET catalog_code=NULL WHERE id=$1")
        .bind(room.provider_id)
        .execute(&pool)
        .await
        .unwrap();
    if let Err(failure) = tested {
        std::panic::resume_unwind(failure);
    }
}
