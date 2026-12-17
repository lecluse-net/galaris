use std::sync::{Mutex, atomic::AtomicBool};

use axum::{
    extract::Request,
    middleware::{self, Next},
    response::Response,
};
use futures_util::FutureExt;
use reqwest::Url;
use tokio::sync::Notify;

use super::{
    claude_checkout::{FIRST_NOTE, checkouts},
    legacy_archive::configure_chat,
    *,
};
use crate::{
    app::{
        chat::{deep_router, message_router},
        llm::{
            rig::provider_transport,
            store::{hydrate_result, hydrate_trace},
        },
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
    exercise_image(false, false).await;
}

#[tokio::test]
#[ignore = "requires synchronized PostgreSQL, OpenSSH, the image store and the pinned Claude CLI"]
async fn claude_checkout_with_ssh_images_require_both_live_grants() {
    exercise_image(true, false).await;
    exercise_image(true, true).await;
}

async fn exercise_image(with_checkout: bool, revoke_checkout: bool) {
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
    let upstream_work =
        tokio::spawn(async move { axum::serve(upstream_listener, upstream).await.unwrap() });
    let room = Room::create(&pool, &upstream_url).await;
    let token = configure_chat(&pool, &room, &encryption).await;
    sqlx::query("UPDATE public.llms SET input_image=true WHERE id=$1")
        .bind(room.model_id)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO public.role_privileges (role_id,privilege_id)
                 SELECT a.role_id,p.id FROM public.assignments a JOIN public.privileges p ON p.code IN ('FILE_ACCESS','CODE_ACCESS')
                 WHERE a.user_id=$1 AND a.is_default")
        .bind(room.requester).execute(&pool).await.unwrap();
    let checkout = if with_checkout {
        Some(checkouts(&pool, &room, &encryption).await.0)
    } else {
        None
    };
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
        encryption.clone(),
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
                "displayed_repository_id":checkout,
            }))
            .send()
    };
    let request = "Describe this synthetic pixel in one short sentence.";
    gate.armed.store(true, Ordering::Release);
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
    tokio::time::timeout(Duration::from_secs(20), gate.entered.notified())
        .await
        .expect("the first image reached the gateway");
    assert!(wire.lock().unwrap().is_empty());
    gate.release.notify_one();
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
    if with_checkout {
        assert!(seen[0]["system"].to_string().contains(FIRST_NOTE));
    }
    let (run, call, authority, stored): (Uuid, Uuid, Value, String) = sqlx::query_as(
        "SELECT i.id, c.id, i.authority,
                jsonb_build_array(i.request,a.result,to_jsonb(c),
                    (SELECT jsonb_agg(e.payload) FROM public.llm_call_events e WHERE e.call_id=c.id))::text
         FROM public.llm_calls c
         JOIN public.llm_inferences i ON i.request#>>'{origin,submission_id}'=c.deep_submission_id::text
              AND i.request#>>'{origin,session_id}'=c.deep_session_id::text
              AND i.authority->>'scheduled_worker'='native-claude-deep'
         JOIN public.llm_inference_attempts a ON a.inference_id=i.id AND a.number=i.generation
         WHERE c.deep_submission_id=$1 AND c.agent_run_id=$1 AND c.purpose='conversation.deep'",
    )
    .bind(submission)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(authority["conversation_image"]["uri"], uri);
    for private in [request, REPLY, PNG] {
        assert!(!stored.contains(private), "inline image turn content in SQL");
    }

    // Both the provider transcript and the logical turn can be reopened
    // without materializing another copy of the canonical Chat image.
    let store = InferenceStore::new(pool.clone());
    let snapshot = store.read(run).await.unwrap();
    let terminal = snapshot.attempts.last().unwrap().result.as_ref().unwrap();
    assert_eq!(terminal["result"], REPLY);
    assert_eq!(terminal["metadata"]["llm_call_ids"], json!([call]));
    let trace = hydrate_trace(&mut *pool.acquire().await.unwrap(), call)
        .await
        .unwrap()
        .expect("settled Claude image call");
    assert!(trace["prompt"].as_str().unwrap().contains(request));
    assert_eq!(trace["response_text"], REPLY);
    for data in [&authority, &snapshot.request, terminal, &trace] {
        assert!(!data.to_string().contains(PNG));
    }
    assert_eq!(wire.lock().unwrap().len(), 1);

    // Decision 0333: an ordinary replacement stops the unanswered turn.
    // The superseded credential cannot cross the gateway after that commit.
    gate.armed.store(true, Ordering::Release);
    let superseded = submitted_image(&pool, send("This input is superseded.").await.unwrap()).await;
    tokio::time::timeout(Duration::from_secs(20), gate.entered.notified())
        .await
        .expect("the superseded image reached the gateway");
    let queued = submitted_image(&pool, send("Describe the queued synthetic pixel.").await.unwrap()).await;
    assert_eq!(image_admission(&pool, queued).await, ("queued".into(), 0));
    gate.release.notify_one();
    wait_for(&pool, superseded, "interrupted").await;
    let stopped: (bool,Option<Uuid>, i64) = sqlx::query_as(
        "SELECT d.stop_requested,d.response_message_id, (SELECT count(*) FROM public.llm_calls c WHERE c.deep_submission_id=d.id)
         FROM public.deep_submissions d WHERE d.id=$1",
    ).bind(superseded).fetch_one(&pool).await.unwrap();
    assert_eq!(stopped, (true,None,0));

    recover_terminal(&pool, &store, Some(&encryption)).await.unwrap();
    wait_for(&pool, queued, "completed").await;
    assert_eq!(image_admission(&pool, queued).await, ("completed".into(), 1));
    let messages = wire.lock().unwrap()[1]["messages"].to_string();
    assert!(messages.contains("Describe the queued synthetic pixel."));
    assert!(messages.contains(PNG));
    if with_checkout {
        assert!(wire.lock().unwrap()[1]["system"].to_string().contains(FIRST_NOTE));
    }
    let fork = client
        .post(format!("{base}/deep/{queued}/fork"))
        .bearer_auth(&token)
        .send()
        .await
        .unwrap();
    assert_eq!(fork.status(), reqwest::StatusCode::NOT_FOUND);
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
    let queued_status = status["submissions"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["id"] == json!(queued))
        .unwrap();
    assert_eq!(queued_status["can_fork"], false);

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
    let revoked = submitted_image(&pool, send("This queued image will lose access.").await.unwrap()).await;
    assert_eq!(image_admission(&pool, revoked).await, ("queued".into(), 0));
    if revoke_checkout {
        sqlx::query("UPDATE public.code_grants SET mode='read' WHERE workspace_id=$1 AND agent_id=$2")
            .bind(checkout.unwrap()).bind(room.agent_id).execute(&pool).await.unwrap();
    } else {
        sqlx::query("DELETE FROM public.file_aliases WHERE uri=$1")
            .bind(uri).execute(&pool).await.unwrap();
    }
    gate.release.notify_one();
    wait_for(&pool, changed, "interrupted").await;
    let denied: (Option<Uuid>, i64) = sqlx::query_as(
        "SELECT d.response_message_id, (SELECT count(*) FROM public.llm_calls c WHERE c.deep_submission_id=d.id)
         FROM public.deep_submissions d WHERE d.id=$1",
    ).bind(changed).fetch_one(&pool).await.unwrap();
    assert_eq!(denied, (None, 0));
    recover_terminal(&pool, &store, Some(&encryption)).await.unwrap();
    assert_eq!(image_admission(&pool, revoked).await, ("failed".into(), 0));
    assert_eq!(wire.lock().unwrap().len(), 2);
    }).catch_unwind().await;

    cancellation.cancel();
    gate.release.notify_waiters();
    worker.await.unwrap();
    server.abort();
    upstream_work.abort();
    sqlx::query("UPDATE public.llm_providers SET catalog_code=NULL WHERE id=$1")
        .bind(room.provider_id)
        .execute(&pool)
        .await
        .unwrap();
    if let Err(failure) = tested {
        std::panic::resume_unwind(failure);
    }
}

async fn submitted_image(pool: &PgPool, response: reqwest::Response) -> Uuid {
    let admitted: Value = response.error_for_status().unwrap().json().await.unwrap();
    let message: Uuid = serde_json::from_value(admitted["id"].clone()).unwrap();
    sqlx::query_scalar("SELECT id FROM public.deep_submissions WHERE message_id=$1")
        .bind(message)
        .fetch_one(pool)
        .await
        .unwrap()
}

async fn image_admission(pool: &PgPool, submission: Uuid) -> (String, i64) {
    sqlx::query_as(
        "SELECT d.state, (SELECT count(*) FROM public.llm_inferences i
         WHERE i.request#>>'{origin,submission_id}'=d.id::text)
         FROM public.deep_submissions d WHERE d.id=$1",
    )
    .bind(submission)
    .fetch_one(pool)
    .await
    .unwrap()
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
                let receipt: Option<(Uuid, Uuid, Option<Value>)> = sqlx::query_as(
                    "SELECT t.inference_id,t.id,t.result FROM public.llm_inference_attempts t
                     JOIN public.llm_inferences i ON i.id=t.inference_id
                     WHERE i.request#>>'{origin,submission_id}'=$1::text ORDER BY t.started_at DESC NULLS LAST LIMIT 1",
                ).bind(submission.to_string()).fetch_optional(pool).await.unwrap();
                let error = match receipt {
                    Some((run, attempt, Some(value))) => match hydrate_result(run, attempt, value).await {
                        Ok(result) => result["metadata"]["error"].to_string(),
                        Err(error) => error.to_string(),
                    },
                    _ => "no terminal receipt".into(),
                };
                panic!("expected {expected}, got {state} ({error})");
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    })
    .await
    .expect("Claude Deep image should settle");
}
