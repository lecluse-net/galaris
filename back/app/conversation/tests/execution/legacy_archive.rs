use std::sync::Mutex;

use axum::{
    extract::Request,
    http::{Method, StatusCode},
    middleware::{self, Next},
    response::Response,
};
use jsonwebtoken::{EncodingKey, Header, encode};
use reqwest::{Client, Url};
use tokio::sync::{Notify, watch};

use super::{
    claude_checkout::{FIRST_NOTE, checkouts},
    *,
};
use crate::{
    app::{
        chat::message_router, inference::transport::provider_transport,
        messenger::native_resources::image_fixture::{PNG, publish_image},
    },
    core::{params, storage::configured_image_root},
};

const OLD_INPUT: &str = "Question historique visible et synthétique.";
const OLD_REPLY: &str = "Réponse historique visible et synthétique.";
const RUST_REPLY: &str = "Réponse native reconstituée.";
const OPAQUE_TOOL: &str = "toolu_synthetic_archive_never_replay";

#[derive(Default)]
struct Provider {
    messages: Mutex<Vec<Value>>,
    counts: AtomicUsize,
}

struct Fence {
    block: std::sync::atomic::AtomicBool,
    arrived: Notify,
    release: watch::Sender<bool>,
}

async fn pause_at_gateway(
    State(fence): State<Arc<Fence>>,
    request: Request,
    next: Next,
) -> Response {
    if request.method() == Method::POST && fence.block.load(Ordering::SeqCst) {
        let mut release = fence.release.subscribe();
        fence.arrived.notify_one();
        release.wait_for(|ready| *ready).await.unwrap();
    }
    next.run(request).await
}

#[tokio::test]
#[ignore = "requires synchronized disposable PostgreSQL and the pinned Claude Agent executable"]
async fn postgres_agent_official_claude_deep_rebuilds_python_history_from_the_live_journal() {
    rebuild_python_history(false).await;
}

#[tokio::test]
#[ignore = "requires synchronized PostgreSQL, OpenSSH and the pinned Claude Agent executable"]
async fn claude_checkout_with_ssh_migrates_visible_python_history_without_replaying_tools() {
    rebuild_python_history(true).await;
}

async fn rebuild_python_history(with_checkout: bool) {
    let pool = test_pool().await;
    let binary = verified_claude_cli().await;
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
            post(|State(provider): State<Arc<Provider>>| async move {
                provider.counts.fetch_add(1, Ordering::SeqCst);
                Json(json!({"input_tokens":11}))
            }),
        )
        .with_state(provider.clone());
    let upstream =
        tokio::spawn(async move { axum::serve(upstream_listener, upstream).await.unwrap() });

    let room = Room::create(&pool, &upstream_url).await;
    let token = configure_chat(&pool, &room, &encryption).await;
    let (old, old_input) = room.deep(&pool, DeepDriver::ClaudeEmbedded).await;
    let (old_reply, archived_history, archived_checkpoint) =
        finish_python_turn(&pool, &room, &old, old_input, &encryption).await;
    let checkout = if with_checkout {
        sqlx::query("INSERT INTO public.role_privileges (role_id,privilege_id)
            SELECT a.role_id,p.id FROM public.assignments a JOIN public.privileges p ON p.code IN ('CODE_ACCESS','FILE_ACCESS')
            WHERE a.user_id=$1 AND a.is_default")
            .bind(room.requester).execute(&pool).await.unwrap();
        let checkout = checkouts(&pool, &room, &encryption).await.0;
        sqlx::query("UPDATE public.deep_sessions SET workspace_id=$2,workspace_bound=true WHERE id=$1")
            .bind(old.session_id).bind(checkout).execute(&pool).await.unwrap();
        Some(checkout)
    } else {
        None
    };
    let images = if with_checkout {
        sqlx::query("UPDATE public.llms SET input_image=true WHERE id=$1")
            .bind(room.model_id)
            .execute(&pool)
            .await
            .unwrap();
        vec![publish_image(
            &pool, &configured_image_root().unwrap(), room.id, room.requester, room.connection_id,
        ).await]
    } else {
        vec![]
    };

    let root = Scratch::new();
    let cancellation = CancellationToken::new();
    let fence = Arc::new(Fence {
        block: std::sync::atomic::AtomicBool::new(false),
        arrived: Notify::new(),
        release: watch::channel(false).0,
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let web = format!("http://{}", listener.local_addr().unwrap());
    let app = embedded_anthropic::routes()
        .layer(middleware::from_fn_with_state(
            fence.clone(),
            pause_at_gateway,
        ))
        .merge(message_router::routes())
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
            binary,
            root.path().to_owned(),
            Url::parse(&format!("{web}/api/llm/anthropic")).unwrap(),
        ),
    );
    let transport = provider_transport().unwrap();
    let client = transport.inner().unwrap();
    let endpoint = format!("{web}/api/chat/rooms/{}/messages", room.id);
    let first = chat_with_resources(
        client, &pool, &endpoint, &token, "Premier tour natif.", &images,
    ).await;
    assert_ne!(first.0, old.session_id);
    let worker = tokio::spawn(claude_queue::serve(
        pool.clone(),
        encryption,
        executor,
        cancellation.clone(),
    ));
    assert_eq!(
        wait_deep_resolution(&pool, first.1).await,
        ("completed".into(), None)
    );
    {
        let turns = provider.messages.lock().unwrap();
        assert_eq!(turns.len(), 1);
        let first = turns[0]["messages"].to_string();
        assert!(first.contains(OLD_INPUT) && first.contains(OLD_REPLY));
        assert!(!first.contains(OPAQUE_TOOL) && !first.contains("tool_result"));
        if with_checkout {
            assert!(turns[0]["system"].to_string().contains(FIRST_NOTE));
            assert!(first.contains(PNG));
        }
    }

    let counts_before = provider.counts.load(Ordering::SeqCst);
    fence.block.store(true, Ordering::SeqCst);
    let denied = chat_with_resources(
        client,
        &pool,
        &endpoint,
        &token,
        "Tour retiré avant l’appel.",
        &images,
    )
    .await;
    assert_eq!(denied.0, first.0);
    tokio::time::timeout(Duration::from_secs(30), fence.arrived.notified())
        .await
        .unwrap();
    sqlx::query("UPDATE messenger_messages SET deleted_at=clock_timestamp() WHERE id=$1")
        .bind(old_reply)
        .execute(&pool)
        .await
        .unwrap();
    fence.release.send_replace(true);
    fence.block.store(false, Ordering::SeqCst);
    assert_eq!(
        wait_deep_resolution(&pool, denied.1).await,
        ("interrupted".into(), None)
    );
    assert_eq!(provider.messages.lock().unwrap().len(), 1);
    assert_eq!(provider.counts.load(Ordering::SeqCst), counts_before);
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM llm_calls WHERE deep_submission_id=$1")
            .bind(denied.1)
            .fetch_one(&pool)
            .await
            .unwrap(),
        0,
    );

    let next = chat(
        client,
        &pool,
        &endpoint,
        &token,
        "Reconstruis le dernier échange.",
    )
    .await;
    assert_eq!(next.0, first.0);
    assert_eq!(
        wait_deep_resolution(&pool, next.1).await,
        ("completed".into(), None)
    );
    {
        let turns = provider.messages.lock().unwrap();
        assert_eq!(turns.len(), 2);
        let last = turns[1]["messages"].to_string();
        assert!(last.contains("Premier tour natif.") && last.contains(RUST_REPLY));
        assert!(!last.contains(PNG));
        assert!(
            !last.contains(OLD_REPLY) && !last.contains(OLD_INPUT) && !last.contains(OPAQUE_TOOL)
        );
    }
    let preserved: (bool, Value, String, String, String, Option<Uuid>) = sqlx::query_as(
        "SELECT s.closed_at IS NOT NULL,s.target,s.native_history,d.encrypted_native_history,d.encrypted_checkpoint,d.response_message_id
         FROM deep_sessions s JOIN deep_submissions d ON d.session_id=s.id WHERE d.id=$1",
    ).bind(old.submission_id).fetch_one(&pool).await.unwrap();
    assert_eq!(
        preserved,
        (
            true,
            python_target(room.agent_id),
            archived_history.clone(),
            archived_history,
            archived_checkpoint,
            Some(old_reply),
        )
    );
    let successor: (String, bool, Option<Uuid>, bool) = sqlx::query_as(
        "SELECT target#>>'{metadata,canonical_history_source}',native_history IS NULL,workspace_id,workspace_bound
         FROM deep_sessions WHERE id=$1 AND closed_at IS NULL",
    )
    .bind(first.0)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(successor, (old.session_id.to_string(), true, checkout, with_checkout));
    sqlx::query("UPDATE llm_providers SET catalog_code=NULL WHERE id=$1")
        .bind(room.provider_id)
        .execute(&pool)
        .await
        .unwrap();
    cancellation.cancel();
    worker.await.unwrap();
    server.abort();
    upstream.abort();
}

pub(super) async fn configure_chat(pool: &PgPool, room: &Room, encryption: &Encryption) -> String {
    sqlx::query("UPDATE llm_providers SET catalog_code='anthropic-api',api_key=$2 WHERE id=$1")
        .bind(room.provider_id)
        .bind(encryption.encrypt("synthetic-archive-model-token"))
        .execute(pool)
        .await
        .unwrap();
    let profile: i32 = sqlx::query_scalar(
        "INSERT INTO llm_profiles(code,label,text_standard_llm_id,created_at,updated_at)
         VALUES($1,'Archive fixture',$2,now(),now()) RETURNING id",
    )
    .bind(format!("archive-{}", room.id))
    .bind(room.model_id)
    .fetch_one(pool)
    .await
    .unwrap();
    sqlx::query("UPDATE agents SET profile_id=$2,agent_driver='claude_embedded' WHERE id=$1")
        .bind(room.agent_id)
        .bind(profile)
        .execute(pool)
        .await
        .unwrap();
    let role: i32 = sqlx::query_scalar("INSERT INTO roles(code) VALUES($1) RETURNING id")
        .bind(format!("archive-{}", room.id))
        .fetch_one(pool)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO role_privileges (role_id,privilege_id)
         SELECT $1,id FROM privileges WHERE code IN ('CHAT_SEND','CHAT_ACCESS','CHAT_MANAGE')",
    )
    .bind(role)
    .execute(pool)
    .await
    .unwrap();
    sqlx::query("INSERT INTO assignments (user_id,role_id,is_default) VALUES($1,$2,true)")
        .bind(room.requester)
        .bind(role)
        .execute(pool)
        .await
        .unwrap();
    let email: String = sqlx::query_scalar("SELECT email FROM users WHERE id=$1")
        .bind(room.requester)
        .fetch_one(pool)
        .await
        .unwrap();
    let auth_key = params::auth_key(pool, encryption).await.unwrap();
    encode(
        &Header::default(),
        &json!({
            "sub":email,"user_id":room.requester,"role_id":role,"exp":Utc::now().timestamp()+180,
        }),
        &EncodingKey::from_secret(auth_key.as_bytes()).expect("valid test signing key"),
    )
    .unwrap()
}

fn python_target(agent: i32) -> Value {
    json!({
        "provider_code":"claude_embedded",
        "target_ref":format!("agent:{agent}:driver:claude_embedded"),
        "revision":"","transport":"embedded","ready":true,"descriptor":null,
        "capabilities":{"execution":["streaming","checkpoints"],"management":[],"unavailable":{}},
        "metadata":{},
    })
}

async fn finish_python_turn(
    pool: &PgPool,
    room: &Room,
    claim: &DeepClaim,
    input: Uuid,
    encryption: &Encryption,
) -> (Uuid, String, String) {
    let mut db = pool.begin().await.unwrap();
    let reply = Uuid::new_v4();
    sqlx::query("UPDATE messenger_messages SET text=$2 WHERE id=$1")
        .bind(input)
        .bind(format!("@deep {OLD_INPUT}"))
        .execute(&mut *db)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO messenger_messages (id,connection_id,service_id,platform,remote_message_id,
             direction,messenger_room_id,messenger_user_id,sender_messenger_user_id,room_id,user_id,text,reply_to,status,metadata)
         VALUES ($1,$2,$3,'internal',$1::uuid::text,'outbound',$4,$5,$6,$4::uuid::text,$7,$8,$9,'accepted',$10)",
    ).bind(reply).bind(room.connection_id).bind(room.service_id).bind(room.id)
     .bind(room.requester_identity).bind(room.agent_identity).bind(format!("user:{}",room.requester))
     .bind(OLD_REPLY).bind(input.to_string())
     .bind(json!({"deep_session":claim.session_id,"deep_submission":claim.submission_id}))
     .execute(&mut *db).await.unwrap();
    let transcript = [
        json!({"message":{"role":"assistant","content":[{"type":"tool_use","id":OPAQUE_TOOL,"name":"legacy_private_tool","input":{}}]}}),
        json!({"message":{"role":"user","content":[{"type":"tool_result","tool_use_id":OPAQUE_TOOL,"content":"Opaque and private."}]}}),
    ].map(|line| line.to_string()).join("\n");
    let history = encryption.encrypt(
        &json!({
            "format":"galaris.claude-deep-history/v1","deep_session":claim.session_id,
            "sdk_session":Uuid::new_v4(),"transcript":transcript,
        })
        .to_string(),
    );
    let checkpoint = encryption.encrypt("Opaque historical effect receipt, never opened.");
    sqlx::query("UPDATE deep_sessions SET native_history=$2,target=$3 WHERE id=$1")
        .bind(claim.session_id)
        .bind(&history)
        .bind(python_target(room.agent_id))
        .execute(&mut *db)
        .await
        .unwrap();
    sqlx::query(
        "UPDATE deep_submissions SET state='completed',lease_token=NULL,lease_until=NULL,
         response_message_id=$2,encrypted_native_history=$3,encrypted_checkpoint=$4 WHERE id=$1",
    )
    .bind(claim.submission_id)
    .bind(reply)
    .bind(&history)
    .bind(&checkpoint)
    .execute(&mut *db)
    .await
    .unwrap();
    db.commit().await.unwrap();
    (reply, history, checkpoint)
}

pub(super) async fn chat(
    client: &Client,
    pool: &PgPool,
    endpoint: &str,
    token: &str,
    prompt: &str,
) -> (Uuid, Uuid) {
    chat_with_resources(client, pool, endpoint, token, prompt, &[]).await
}

async fn chat_with_resources(
    client: &Client,
    pool: &PgPool,
    endpoint: &str,
    token: &str,
    prompt: &str,
    resources: &[String],
) -> (Uuid, Uuid) {
    let response = client.post(endpoint).bearer_auth(token).json(&json!({
        "client_message_id":Uuid::new_v4(),"text":format!("@deep {prompt}"),"text_format":"composer",
        "resource_uris":resources,
    })).send().await.unwrap();
    let status = response.status();
    let body: Value = response.json().await.unwrap();
    assert_eq!(status, StatusCode::CREATED, "{body:?}");
    let input = serde_json::from_value::<Uuid>(body["id"].clone()).unwrap();
    sqlx::query_as("SELECT session_id,id FROM deep_submissions WHERE message_id=$1")
        .bind(input)
        .fetch_one(pool)
        .await
        .unwrap()
}

async fn answer(
    State(provider): State<Arc<Provider>>,
    Json(request): Json<Value>,
) -> impl IntoResponse {
    let index = {
        let mut messages = provider.messages.lock().unwrap();
        messages.push(request);
        messages.len()
    };
    let frames = [
        json!({"type":"message_start","message":{"type":"message","id":format!("msg_archive_fixture_{index}"),"role":"assistant",
            "model":"fixture-model","content":[],"stop_reason":null,"stop_sequence":null,"usage":{"input_tokens":11,"output_tokens":0}}}),
        json!({"type":"content_block_start","index":0,"content_block":{"type":"text","text":""}}),
        json!({"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":RUST_REPLY}}),
        json!({"type":"content_block_stop","index":0}),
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
#[ignore = "requires the synchronized disposable Rust integration database"]
async fn postgres_deep_history_counts_messages_and_freezes_the_window() {
    use crate::app::conversation::deep_text_admission::{self as deep, canonical_history};

    let pool = test_pool().await;
    let room = Room::create(&pool, "http://127.0.0.1:1/v1").await;
    let key = Encryption::from_master_key(Some("synthetic history master passphrase"), false).unwrap();
    let driver = DeepDriver::ClaudeEmbedded;
    let (claim, input) = room.deep(&pool, driver).await;
    let session = claim.session_id;
    finish_python_turn(&pool, &room, &claim, input, &key).await;
    for index in 1..=12 {
        let (claim, input) = room.deep_in_session(&pool, driver, session).await;
        finish_python_turn(&pool, &room, &claim, input, &key).await;
        sqlx::query("UPDATE messenger_messages SET text=$2 WHERE id=$1")
            .bind(input)
            .bind(format!("@deep Question {index}"))
            .execute(&pool)
            .await
            .unwrap();
    }
    let (active, current) = room.deep_in_session(&pool, driver, session).await;
    let scope = canonical_history::Scope {
        room: room.id,
        agent: room.agent_id,
        requester: room.requester,
        archive: None,
        successor: session,
        input: current,
        workspace: None,
    };
    let mut db = pool.begin().await.unwrap();
    let initial = deep::pair_limit(&mut db).await.unwrap();
    sqlx::query("UPDATE deep_sessions SET target=$2 WHERE id=$1")
        .bind(session)
        .bind(deep::native_target(room.agent_id, driver.code()))
        .execute(&mut *db)
        .await
        .unwrap();
    sqlx::query("UPDATE deep_submissions SET inference_admission=inference_admission || $2 WHERE id=$1")
        .bind(active.submission_id)
        .bind(json!({"history_pairs":initial}))
        .execute(&mut *db)
        .await
        .unwrap();
    let capture = crate::app::conversation::execution::claude_history::prepare(&mut db, &active, &key)
        .await.unwrap().unwrap();
    assert!(capture.previous.is_none());
    let first = canonical_history::snapshot(&mut db, &scope, Some(initial), None).await.unwrap();
    assert_eq!(first.messages.len(), 24);
    assert!(first.messages[0].content.ends_with(" | human] Question 1"));
    assert!(first.messages[22].content.ends_with(" | human] Question 12"));
    assert!(first.messages[23].content.ends_with(&format!(" | AI] {OLD_REPLY}")));
    assert!(first.messages[23].content.contains(&format!("agent:{}", room.agent_id)));
    for (count, pairs) in [(5, 2), (1, 0), (26, 13)] {
        sqlx::query("UPDATE params SET value=$1 WHERE name='MESSENGER_SESSION_MAX_MESSAGES'")
            .bind(count.to_string())
            .execute(&mut *db)
            .await
            .unwrap();
        let limit = deep::pair_limit(&mut db).await.unwrap();
        assert_eq!(limit, pairs);
        let plain = deep::history(&mut db, room.id, session, deep::HistoryFormat::Plain, Some(limit)).await.unwrap();
        let fresh = canonical_history::snapshot(&mut db, &scope, Some(limit), None).await.unwrap();
        assert_eq!(plain.len(), pairs as usize * 2);
        assert_eq!(fresh.messages.len(), plain.len());
        let replay = canonical_history::snapshot(&mut db, &scope, Some(initial), Some(&first.digest)).await.unwrap();
        assert_eq!(replay.digest, first.digest);
        assert_eq!(json!(replay.messages), json!(first.messages));
    }
    db.rollback().await.unwrap();
}
