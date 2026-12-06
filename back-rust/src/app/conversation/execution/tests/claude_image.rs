use std::sync::{Mutex, atomic::AtomicBool};

use axum::{
    extract::Request,
    middleware::{self, Next},
    response::Response,
};
use futures_util::FutureExt;
use reqwest::Url;
use tokio::sync::Notify;

use super::{legacy_archive::configure_chat, *};
use crate::{
    app::{
        chat::{deep_router, message_router},
        llm::rig::provider_transport,
        messenger::native_resources::image_fixture::{PNG, publish_image},
    },
    core::storage::configured_image_root,
};

const REPLY: &str = "Image synthétique Claude reçue.";

#[derive(Default)]
struct BeforeGateway {
    armed: AtomicBool,
    entered: Notify,
    release: Notify,
}

async fn pause_generation(
    State(gate): State<Arc<BeforeGateway>>,
    request: Request,
    next: Next,
) -> Response {
    if request.uri().path().ends_with("/messages") && gate.armed.swap(false, Ordering::AcqRel) {
        gate.entered.notify_one();
        gate.release.notified().await;
    }
    next.run(request).await
}

async fn answer(
    State(wire): State<Arc<Mutex<Vec<Value>>>>,
    Json(request): Json<Value>,
) -> impl IntoResponse {
    wire.lock().unwrap().push(request);
    let frames = [
        json!({"type":"message_start","message":{"type":"message","id":"msg_claude_input_image",
            "role":"assistant","model":"fixture-model","content":[],"stop_reason":null,"stop_sequence":null,
            "usage":{"input_tokens":12,"output_tokens":0}}}),
        json!({"type":"content_block_start","index":0,"content_block":{"type":"text","text":""}}),
        json!({"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":REPLY}}),
        json!({"type":"content_block_stop","index":0}),
        json!({"type":"message_delta","delta":{"stop_reason":"end_turn","stop_sequence":null},"usage":{"output_tokens":5}}),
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
#[ignore = "requires synchronized disposable PostgreSQL, the image fixture store and the pinned Claude Agent executable"]
async fn postgres_agent_official_claude_deep_image_uses_the_canonical_file_without_a_tape() {
    let pool = test_pool().await;
    let master = std::env::var("ENCRYPTION_MASTER_KEY")
        .unwrap_or_else(|_| "synthetic legacy master passphrase 01".into());
    let encryption = Arc::new(Encryption::from_master_key(Some(&master), false).unwrap());
    let upstream_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let upstream_url = format!("http://{}/v1", upstream_listener.local_addr().unwrap());
    let wire = Arc::new(Mutex::new(Vec::new()));
    let upstream = Router::new()
        .route("/v1/messages", post(answer))
        .route(
            "/v1/messages/count_tokens",
            post(|| async { Json(json!({"input_tokens":12})) }),
        )
        .with_state(wire.clone());
    let upstream_task =
        tokio::spawn(async move { axum::serve(upstream_listener, upstream).await.unwrap() });
    let room = Room::create(&pool, &upstream_url).await;
    let token = configure_chat(&pool, &room, &encryption).await;
    sqlx::query("UPDATE public.llms SET input_image=true WHERE id=$1")
        .bind(room.model_id)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO public.role_privileges (role_id,privilege_id)
                 SELECT a.role_id,p.id FROM public.assignments a JOIN public.privileges p ON p.code='FILE_ACCESS'
                 WHERE a.user_id=$1 AND a.is_default")
        .bind(room.requester).execute(&pool).await.unwrap();
    let root = configured_image_root().expect("configured isolated image store");
    let uri = publish_image(&pool, &root, room.id, room.requester, room.connection_id).await;
    let cancellation = CancellationToken::new();
    let workspace = Scratch::new();
    let binary = std::env::var_os("GALARIS_TEST_CLAUDE_CLI").expect("set the bundled CLI path");
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let web = format!("http://{}", listener.local_addr().unwrap());
    let base = format!("{web}/api/chat/rooms/{}", room.id);
    let gate = Arc::new(BeforeGateway::default());
    let app = embedded_anthropic::routes()
        .route_layer(middleware::from_fn_with_state(
            gate.clone(),
            pause_generation,
        ))
        .merge(message_router::routes())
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
            app.into_make_service_with_connect_info::<SocketAddr>(),
        )
        .await
        .unwrap();
    });
    let executor = Arc::new(
        ClaudeExecution::configured(pool.clone(), encryption.clone()).with_test_runtime(
            binary.into(),
            workspace.path().to_owned(),
            Url::parse(&format!("{web}/api/llm/anthropic")).unwrap(),
        ),
    );
    let transport = provider_transport().unwrap();
    let client = transport.inner().unwrap();
    let worker = tokio::spawn(claude_queue::serve(
        pool.clone(),
        encryption,
        executor,
        cancellation.clone(),
    ));
    let tested = std::panic::AssertUnwindSafe(async {
    let endpoint = format!("{base}/messages");
    let send = |prompt: &'static str| {
        client
            .post(&endpoint)
            .bearer_auth(&token)
            .json(&json!({
                "client_message_id":Uuid::new_v4(),"text":format!("@deep {prompt}"),
                "text_format":"composer","resource_uris":[&uri],
            }))
            .send()
    };
    let request = "Describe this synthetic pixel in one short sentence.";
    let admitted: Value = send(request)
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    let anchor: Uuid = serde_json::from_value(admitted["id"].clone()).unwrap();
    let submission: Uuid =
        sqlx::query_scalar("SELECT id FROM public.deep_submissions WHERE message_id=$1")
            .bind(anchor)
            .fetch_one(&pool)
            .await
            .unwrap();
    let status: Value = client
        .get(format!("{base}/deep"))
        .bearer_auth(&token)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(status["submissions"][0]["id"], json!(submission));
    assert_eq!(status["submissions"][0]["can_steer"], false);
    wait_for(&pool, submission, "completed").await;
    let result: (String, bool, i64, Value) = sqlx::query_as(
        "SELECT m.text, s.native_history IS NULL AND d.encrypted_native_history IS NULL AND d.encrypted_checkpoint IS NULL,
                (SELECT count(*) FROM public.llm_calls c WHERE c.deep_submission_id=d.id), d.inference_admission
         FROM public.deep_submissions d JOIN public.deep_sessions s ON s.id=d.session_id
         JOIN public.messenger_messages m ON m.id=d.response_message_id WHERE d.id=$1",
    ).bind(submission).fetch_one(&pool).await.unwrap();
    assert_eq!(result.0, REPLY);
    assert!(result.1);
    assert_eq!(result.2, 1);
    assert!(!result.3.to_string().contains(PNG));
    let seen = wire.lock().unwrap().clone();
    assert_eq!(seen.len(), 1);
    let native = seen[0]["messages"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|message| message["content"].as_array())
        .flatten()
        .find(|part| part["type"] == "image")
        .expect("the CLI sent its native image block");
    assert_eq!(native["source"]["media_type"], "image/png");
    assert_eq!(native["source"]["data"], PNG);
    assert!(seen[0]["messages"].to_string().contains(request));
    assert!(seen[0]["tools"].as_array().is_none_or(Vec::is_empty));
    let journal: (Value, Value, Value) = sqlx::query_as(
        "SELECT i.authority,e.payload,a.result FROM public.llm_calls c
         JOIN public.llm_inferences i ON i.request#>>'{origin,submission_id}'=c.deep_submission_id::text
              AND i.request#>>'{origin,session_id}'=c.deep_session_id::text
              AND i.authority->>'scheduled_worker'='native-claude-deep'
         JOIN public.llm_inference_attempts a ON a.inference_id=i.id AND a.number=i.generation
         JOIN public.llm_call_events e ON e.call_id=c.id AND e.sequence=1
         WHERE c.deep_submission_id=$1 AND c.agent_run_id=$1 AND c.purpose='conversation.deep'",
    )
    .bind(submission)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(journal.0["conversation_image"]["uri"], uri);
    for data in [journal.0, journal.1, journal.2] {
        assert!(!data.to_string().contains(PNG));
    }

    gate.armed.store(true, Ordering::Release);
    let pending: Value = send("")
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    let anchor: Uuid = serde_json::from_value(pending["id"].clone()).unwrap();
    let changed: Uuid =
        sqlx::query_scalar("SELECT id FROM public.deep_submissions WHERE message_id=$1")
            .bind(anchor)
            .fetch_one(&pool)
            .await
            .unwrap();
    tokio::time::timeout(Duration::from_secs(20), gate.entered.notified())
        .await
        .expect("the CLI reached the gateway with its lease-bound image");
    sqlx::query("DELETE FROM public.file_aliases WHERE uri=$1")
        .bind(uri)
        .execute(&pool)
        .await
        .unwrap();
    gate.release.notify_one();
    wait_for(&pool, changed, "interrupted").await;
    let denied: (Option<Uuid>, i64) = sqlx::query_as(
        "SELECT d.response_message_id, (SELECT count(*) FROM public.llm_calls c WHERE c.deep_submission_id=d.id)
         FROM public.deep_submissions d WHERE d.id=$1",
    ).bind(changed).fetch_one(&pool).await.unwrap();
    assert_eq!(denied, (None, 0));
    assert_eq!(wire.lock().unwrap().len(), 1);
    }).catch_unwind().await;

    cancellation.cancel();
    gate.release.notify_waiters();
    worker.await.unwrap();
    server.abort();
    upstream_task.abort();
    sqlx::query("UPDATE public.llm_providers SET catalog_code=NULL WHERE id=$1")
        .bind(room.provider_id)
        .execute(&pool)
        .await
        .unwrap();
    if let Err(failure) = tested {
        std::panic::resume_unwind(failure);
    }
}

async fn wait_for(pool: &PgPool, submission: Uuid, expected: &str) {
    tokio::time::timeout(Duration::from_secs(30), async {
        loop {
            let state: String =
                sqlx::query_scalar("SELECT state FROM public.deep_submissions WHERE id=$1")
                    .bind(submission)
                    .fetch_one(pool)
                    .await
                    .unwrap();
            if state == expected {
                return;
            }
            if !matches!(state.as_str(), "queued" | "running") {
                let error: Option<String> = sqlx::query_scalar(
                    "SELECT t.result#>>'{metadata,error}' FROM public.llm_inference_attempts t
                     JOIN public.llm_inferences i ON i.id=t.inference_id
                     WHERE i.request#>>'{origin,submission_id}'=$1::text ORDER BY t.started_at DESC LIMIT 1",
                ).bind(submission.to_string()).fetch_one(pool).await.unwrap();
                panic!("expected {expected}, got {state}: {error:?}");
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    })
    .await
    .expect("Claude Deep image should settle");
}
