use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};

use axum::{
    Json, Router,
    extract::State,
    http::StatusCode,
    response::{IntoResponse, Response},
    routing::post,
};
use serde_json::Value;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::{
    app::chat::{
        message_router::tests::token,
        push_delivery::tests::{Fixture, test_pool},
    },
    core::{
        http::AppState,
        params::{self, crypto::Encryption},
    },
};

const TEXT: &str = "Le lilas est en fleurs.";
const AUDIO: &[u8] = b"ID3synthetic-private-audio";

async fn synthesize(State(seen): State<Arc<AtomicUsize>>, Json(body): Json<Value>) -> Response {
    let index = seen.fetch_add(1, Ordering::SeqCst);
    assert_eq!(body["model"], "gpt-4o-mini-tts");
    assert_eq!(body["voice"], "echo");
    assert_eq!(body["response_format"], "mp3");
    match index {
        0 => assert_eq!(body["input"], "a".repeat(10_001)),
        1 => assert_eq!(body["input"], TEXT),
        2 => {
            assert_eq!(body["input"], "Un service indisponible.");
            return StatusCode::SERVICE_UNAVAILABLE.into_response();
        }
        _ => panic!("Unexpected synthesis request"),
    }
    (
        [
            ("content-type", "audio/mpeg"),
            ("x-request-id", "synthetic-speech-receipt"),
        ],
        AUDIO,
    )
        .into_response()
}

#[tokio::test]
#[ignore = "requires the disposable PostgreSQL integration database after DbAdmin"]
async fn postgres_chat_playback_uses_message_author_and_rechecks_dialogue_before_billing() {
    let pool = test_pool().await;
    let room = Fixture::new(&pool).await;
    let speaker = Fixture::new(&pool).await;
    // Only the guest author has a voice. The viewer needs a separate
    // dialogue grant to contact that guest.
    let agent: i32 = sqlx::query_scalar("SELECT agent_id FROM messenger_users WHERE id=$1")
        .bind(speaker.sender)
        .fetch_one(&pool)
        .await
        .unwrap();
    let mut tx = pool.begin().await.unwrap();
    sqlx::query("UPDATE messenger_rooms SET kind='group' WHERE id=$1")
        .bind(room.room)
        .execute(&mut *tx)
        .await
        .unwrap();
    sqlx::query("INSERT INTO messenger_room_users(room_id,user_id,role) VALUES($1,$2,'member')")
        .bind(room.room)
        .bind(speaker.sender)
        .execute(&mut *tx)
        .await
        .unwrap();
    let user: Uuid = sqlx::query_scalar(
        "SELECT user_id FROM messenger_room_users WHERE room_id=$1 AND role='owner'",
    )
    .bind(room.room)
    .fetch_one(&mut *tx)
    .await
    .unwrap();
    let human = room.append(&mut tx, user, false).await;
    sqlx::query("UPDATE messenger_messages SET direction='inbound',user_id=$2 WHERE id=$1")
        .bind(human)
        .bind(format!("user:{}", room.viewer))
        .execute(&mut *tx)
        .await
        .unwrap();
    let mut messages = Vec::new();
    for text in [
        format!("  {TEXT}  "),
        String::from("  "),
        "a".repeat(10_001),
        String::from("Un service indisponible."),
    ] {
        let id = room.append(&mut tx, speaker.sender, false).await;
        sqlx::query("UPDATE messenger_messages SET metadata=jsonb_build_object('sender_id',$2::text), text=$3 WHERE id=$1")
            .bind(id).bind(format!("agent:{agent}")).bind(text).execute(&mut *tx).await.unwrap();
        messages.push(id);
    }
    let [message, blank, oversized, failure]: [Uuid; 4] = messages.try_into().unwrap();
    let pending = room.append(&mut tx, speaker.sender, false).await;
    sqlx::query(
        "UPDATE messenger_messages SET metadata=jsonb_build_object(
            'sender_id',$2::text,'conversation_output_pending',true) WHERE id=$1",
    )
    .bind(pending)
    .bind(format!("agent:{agent}"))
    .execute(&mut *tx)
    .await
    .unwrap();
    tx.commit().await.unwrap();

    let master = std::env::var("ENCRYPTION_MASTER_KEY")
        .unwrap_or_else(|_| "synthetic legacy master passphrase 01".into());
    let encryption = Arc::new(Encryption::from_master_key(Some(&master), false).unwrap());
    let key = params::auth_key(&pool, &encryption).await.unwrap();
    let email: String = sqlx::query_scalar("SELECT email FROM users WHERE id=$1")
        .bind(room.viewer)
        .fetch_one(&pool)
        .await
        .unwrap();
    let bearer = token(room.viewer, &email, room.role, &key);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}/api/chat/rooms", listener.local_addr().unwrap());
    let api = super::super::routes().with_state(AppState {
        pool: pool.clone(),
        encryption: Some(encryption),
        shutdown: CancellationToken::new(),
        secure_cookies: false,
    });
    let server = tokio::spawn(async move { axum::serve(listener, api).await.unwrap() });
    let client = crate::app::llm::provider_resources::client().unwrap();
    let play = |room: Uuid, id: Uuid, query: &str| {
        client
            .post(format!(
                "{base}/{room}/messages/{id}/speech?language=fr-FR{query}"
            ))
            .bearer_auth(&bearer)
            .send()
    };
    assert_eq!(
        play(room.room, message, "").await.unwrap().status(),
        StatusCode::SERVICE_UNAVAILABLE
    );

    let seen = Arc::new(AtomicUsize::new(0));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/v1", listener.local_addr().unwrap());
    let provider = Router::new()
        .route("/v1/audio/speech", post(synthesize))
        .with_state(seen.clone());
    let upstream = tokio::spawn(async move { axum::serve(listener, provider).await.unwrap() });
    let model:i32=sqlx::query_scalar(
        "WITH provider AS (
            INSERT INTO llm_providers(name,base_url,api_key) VALUES($1,$2,'synthetic-speech-key') RETURNING id
         ) INSERT INTO llms(llm_provider_id,code,llm_name,label,resource_type,primary_capability,service_capabilities)
         SELECT id,$1,'voice:echo','Synthetic speaker','voice','speech','[\"speech\"]' FROM provider RETURNING id")
        .bind(format!("playback-{agent}")).bind(url).fetch_one(&pool).await.unwrap();
    sqlx::query("UPDATE agents SET voice='tts:'||$2::integer::text WHERE id=$1")
        .bind(agent)
        .bind(model)
        .execute(&pool)
        .await
        .unwrap();

    let delegated = format!("&agent_id={agent}");
    assert_eq!(
        play(room.room, message, &delegated).await.unwrap().status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        play(speaker.room, message, "").await.unwrap().status(),
        StatusCode::FORBIDDEN
    );
    for id in [pending, Uuid::new_v4()] {
        assert_eq!(
            play(room.room, id, "").await.unwrap().status(),
            StatusCode::NOT_FOUND
        );
    }
    for id in [human, blank] {
        assert_eq!(
            play(room.room, id, "").await.unwrap().status(),
            StatusCode::UNPROCESSABLE_ENTITY
        );
    }
    assert_eq!(seen.load(Ordering::SeqCst), 0);
    let long = play(room.room, oversized, "").await.unwrap();
    assert_eq!(long.status(), StatusCode::OK);
    assert_eq!(long.bytes().await.unwrap().as_ref(), AUDIO);
    let reply = play(room.room, message, "").await.unwrap();
    assert_eq!(reply.status(), StatusCode::OK);
    assert_eq!(reply.headers()["content-type"], "audio/mpeg");
    assert_eq!(reply.headers()["cache-control"], "private, no-store");
    assert_eq!(reply.bytes().await.unwrap().as_ref(), AUDIO);

    room.grant("AGENT_MANAGE_ALL", false).await;
    assert_eq!(
        play(room.room, message, "").await.unwrap().status(),
        StatusCode::NOT_FOUND
    );
    room.grant("AGENT_MANAGE_ALL", true).await;
    room.grant("CHAT_ACCESS", false).await;
    assert_eq!(
        play(room.room, message, "").await.unwrap().status(),
        StatusCode::FORBIDDEN
    );
    room.grant("CHAT_ACCESS", true).await;
    assert_eq!(seen.load(Ordering::SeqCst), 2);
    room.grant("CHAT_IMPERSONATE", true).await;
    assert_eq!(
        play(room.room, failure, &delegated).await.unwrap().status(),
        StatusCode::BAD_GATEWAY
    );
    sqlx::query(
        "INSERT INTO llm_user_budgets(user_id,monthly_limit) VALUES ($1,0)
         ON CONFLICT(user_id) DO UPDATE SET monthly_limit=0",
    )
    .bind(room.viewer)
    .execute(&pool)
    .await
    .unwrap();
    assert_eq!(
        play(room.room, message, "").await.unwrap().status(),
        StatusCode::TOO_MANY_REQUESTS
    );
    assert_eq!(seen.load(Ordering::SeqCst), 3);

    let totals:(i64,i64,i64)=sqlx::query_as(
        "SELECT count(*), count(*) FILTER(WHERE status='completed' AND cost=0 AND cost_estimated
           AND upstream_request_id='synthetic-speech-receipt'),count(*) FILTER(WHERE status='failed')
         FROM llm_calls WHERE requester_user_id=$1 AND agent_id=$2 AND llm_id=$3 AND purpose='audio.speech'")
        .bind(room.viewer).bind(agent).bind(model).fetch_one(&pool).await.unwrap();
    assert_eq!(totals, (3, 2, 1));
    let receipts: Vec<String> = sqlx::query_scalar(
        "SELECT row_to_json(c)::text||coalesce(e.payload::text,'')
         FROM llm_calls c LEFT JOIN llm_call_events e ON c.id=e.call_id WHERE c.llm_id=$1",
    )
    .bind(model)
    .fetch_all(&pool)
    .await
    .unwrap();
    for row in receipts {
        for private in [
            TEXT,
            "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
            "Un service indisponible.",
            "ID3synthetic-private-audio",
        ] {
            assert!(!row.contains(private));
        }
    }
    server.abort();
    upstream.abort();
}
