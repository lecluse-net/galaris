use std::{
    collections::VecDeque,
    sync::{
        Mutex,
        atomic::{AtomicUsize, Ordering},
    },
};

use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use p256::{SecretKey, elliptic_curve::sec1::ToEncodedPoint};
use reqwest::header;
use serde_json::Value;

use super::super::push_delivery::tests::{Fixture, test_pool};
use super::*;
use crate::{app::chat::message_router::tests::token, core::http::AppState};

struct PushFixture {
    statuses: Mutex<VecDeque<StatusCode>>,
    calls: AtomicUsize,
}

impl Transport for PushFixture {
    fn send(&self, request: Envelope) -> BoxFuture<'_, Outcome> {
        Box::pin(async move {
            assert!(request.endpoint.as_str() == "https://push.example.invalid/fixture");
            assert!(request.headers[header::AUTHORIZATION].is_sensitive());
            assert!(
                request.headers[header::AUTHORIZATION]
                    .to_str()
                    .unwrap()
                    .starts_with("vapid t=")
            );
            assert!(request.headers[header::CONTENT_ENCODING] == "aes128gcm");
            assert!(request.body.len() > 86);
            assert!(
                !request
                    .body
                    .windows(b"Synthetic confidential text".len())
                    .any(|bytes| bytes == b"Synthetic confidential text")
            );
            self.calls.fetch_add(1, Ordering::SeqCst);
            let status = self
                .statuses
                .lock()
                .unwrap()
                .pop_front()
                .expect("unexpected extra push attempt");
            assert_eq!(
                request.body.len() > 4096,
                status == StatusCode::PAYLOAD_TOO_LARGE
            );
            classify(status)
        })
    }
}

#[test]
fn notification_preserves_deep_link_badge_and_current_preview_preference() {
    let mut dispatch = Dispatch {
        user_id: 1,
        room_id: Uuid::new_v4(),
        message_id: Uuid::new_v4(),
        agent_id: 1,
        label: " Room ".into(),
        sender: Some("Agent".into()),
        text: "Reply\nsecret".into(),
        show_preview: false,
        endpoint_encrypted: String::new(),
        p256dh_encrypted: String::new(),
        auth_encrypted: String::new(),
    };
    let expected = json!({"title":"Room","body":"Agent","icon":"/pwa/icon-192.png","badge":"/pwa/icon-192.png",
        "tag":format!("chat-message-{}",dispatch.message_id), "unreadCount":3,
        "data":{"url":format!("/chat?room={}",dispatch.room_id),"roomId":dispatch.room_id,"messageId":dispatch.message_id}});
    let value: Value = serde_json::from_slice(&notice(&dispatch, 3, false)).unwrap();
    assert_eq!(value, expected);
    dispatch.show_preview = true;
    let value: Value = serde_json::from_slice(&notice(&dispatch, 3, false)).unwrap();
    assert_eq!(value["body"], "Agent: Reply secret");
    let compact: Value = serde_json::from_slice(&notice(&dispatch, 3, true)).unwrap();
    assert_eq!(compact["data"], expected["data"]);
    assert_eq!(compact["body"], "Galaris");
    assert!(matches!(
        classify(StatusCode::PAYLOAD_TOO_LARGE),
        Outcome::TooLarge
    ));
    assert!(matches!(
        classify(StatusCode::TEMPORARY_REDIRECT),
        Outcome::Rejected
    ));
}

#[tokio::test]
#[ignore = "requires the disposable PostgreSQL integration database after DbAdmin"]
async fn postgres_chat_push_worker_checks_presence_and_authority_and_settles_one_effect() {
    let pool = test_pool().await;
    let master = std::env::var("ENCRYPTION_MASTER_KEY")
        .unwrap_or_else(|_| "synthetic legacy master passphrase 01".into());
    let encryption = Arc::new(Encryption::from_master_key(Some(&master), false).unwrap());
    assert!(push_service::identity(&pool, &encryption).await.is_some());
    let fixture = Fixture::new(&pool).await;
    let public = SecretKey::from_slice(&[7; 32])
        .unwrap()
        .public_key()
        .to_encoded_point(false);
    sqlx::query("UPDATE public.chat_push_subscriptions SET endpoint_encrypted=$2,p256dh_encrypted=$3,auth_encrypted=$4 WHERE id=$1")
        .bind(fixture.device).bind(encryption.encrypt("https://push.example.invalid/fixture"))
        .bind(encryption.encrypt(&URL_SAFE_NO_PAD.encode(public.as_bytes())))
        .bind(encryption.encrypt(&URL_SAFE_NO_PAD.encode([0xA3;16]))).execute(&pool).await.unwrap();
    let worker = Worker::new(pool.clone(), encryption.clone());
    let transport = PushFixture {
        statuses: Mutex::new(VecDeque::from([
            StatusCode::TOO_MANY_REQUESTS,
            StatusCode::CREATED,
            StatusCode::PAYLOAD_TOO_LARGE,
            StatusCode::CREATED,
            StatusCode::GONE,
        ])),
        calls: AtomicUsize::new(0),
    };
    let absent = |_, _| false;

    let viewed = fixture.next().await;
    let socket = DisplaySocket::open(&pool, &fixture, encryption).await;
    let room = format!("ChatRoom:{}", fixture.room);
    socket.ack(1, "room.join", json!({"room":room})).await;
    assert!(!websocket::is_displayed_by_user(
        &socket.io,
        fixture.viewer,
        &room
    ));
    socket.ack(2, "room.display", json!({"room":room})).await;
    assert_eq!(
        websocket::displaying_users(&socket.io, &room),
        vec![fixture.viewer]
    );

    let mut producer = pool.begin().await.unwrap();
    let not_queued = fixture.append(&mut producer, fixture.sender, true).await;
    assert_eq!(
        push_delivery::enqueue_except(
            &mut producer,
            fixture.room,
            not_queued,
            &websocket::displaying_users(&socket.io, &room)
        )
        .await
        .unwrap(),
        0
    );
    producer.rollback().await.unwrap();
    worker
        .process(
            &viewed,
            &|user, room| {
                websocket::is_displayed_by_user(&socket.io, user, &format!("ChatRoom:{room}"))
            },
            &transport,
        )
        .await
        .unwrap();
    assert_eq!(fixture.state(viewed.id).await.0, "cancelled");
    socket.ack(3, "room.display", json!({"room":null})).await;
    assert!(websocket::displaying_users(&socket.io, &room).is_empty());
    socket.close().await;
    let became_visible = fixture.next().await;
    let presence_checks = AtomicUsize::new(0);
    worker
        .process(
            &became_visible,
            &|_, _| presence_checks.fetch_add(1, Ordering::SeqCst) > 0,
            &transport,
        )
        .await
        .unwrap();
    assert_eq!(fixture.state(became_visible.id).await.0, "cancelled");
    assert_eq!(presence_checks.load(Ordering::SeqCst), 2);

    let revoked = fixture.next().await;
    fixture.grant("CHAT_ACCESS", false).await;
    worker.process(&revoked, &absent, &transport).await.unwrap();
    assert_eq!(fixture.state(revoked.id).await.0, "cancelled");
    fixture.grant("CHAT_ACCESS", true).await;
    assert_eq!(transport.calls.load(Ordering::SeqCst), 0);

    struct Stalled(AtomicUsize);
    impl Transport for Stalled {
        fn send(&self, _: Envelope) -> BoxFuture<'_, Outcome> {
            self.0.fetch_add(1, Ordering::SeqCst);
            Box::pin(std::future::pending())
        }
    }
    let stalled = Stalled(AtomicUsize::new(0));
    let ambiguous = fixture.next().await;
    tokio::time::timeout(SEND_TIMEOUT + Duration::from_secs(3), async {
        worker.process(&ambiguous, &absent, &stalled).await.unwrap();
        worker.process(&ambiguous, &absent, &stalled).await.unwrap();
    }).await.unwrap();
    assert_eq!(stalled.0.load(Ordering::SeqCst), 1);
    assert_eq!(fixture.state(ambiguous.id).await.0, "failed");

    let first = fixture.next().await;
    worker.process(&first, &absent, &transport).await.unwrap();
    assert_eq!(
        fixture.state(first.id).await,
        ("pending".to_owned(), 1, None)
    );
    worker.process(&first, &absent, &transport).await.unwrap();
    assert_eq!(transport.calls.load(Ordering::SeqCst), 1);
    fixture.make_due(first.id).await;
    let retry = fixture.take(first.id).await;
    worker.process(&retry, &absent, &transport).await.unwrap();
    let delivered = fixture.state(first.id).await;
    assert_eq!((delivered.0.as_str(), delivered.1), ("sent", 2));
    assert!(delivered.2.is_some());
    worker.process(&retry, &absent, &transport).await.unwrap();
    assert_eq!(fixture.state(first.id).await, delivered);

    // A provider can accept more than the RFC minimum. Try the full notice
    // first and replace it only after an explicit refusal.
    sqlx::query("UPDATE messenger_rooms SET label=repeat('🌱',500) WHERE id=$1")
        .bind(fixture.room)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("UPDATE messenger_users SET display_name=repeat('🌱',500) WHERE id=$1")
        .bind(fixture.sender)
        .execute(&pool)
        .await
        .unwrap();
    let large = fixture.next().await;
    worker.process(&large, &absent, &transport).await.unwrap();
    worker.process(&large, &absent, &transport).await.unwrap();
    assert_eq!(transport.calls.load(Ordering::SeqCst), 4);
    let delivered = fixture.state(large.id).await;
    assert_eq!((delivered.0.as_str(), delivered.1), ("sent", 1));
    sqlx::query("UPDATE messenger_rooms SET label='Synthetic Push room' WHERE id=$1")
        .bind(fixture.room)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("UPDATE messenger_users SET display_name='' WHERE id=$1")
        .bind(fixture.sender)
        .execute(&pool)
        .await
        .unwrap();

    let gone = fixture.next().await;
    assert!(matches!(classify(StatusCode::NOT_FOUND), Outcome::Gone));
    worker.process(&gone, &absent, &transport).await.unwrap();
    worker.process(&gone, &absent, &transport).await.unwrap();
    assert_eq!(fixture.state(gone.id).await.0, "cancelled");
    let enabled: bool =
        sqlx::query_scalar("SELECT enabled FROM public.chat_push_subscriptions WHERE id=$1")
            .bind(fixture.device)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert!(!enabled);
    assert_eq!(transport.calls.load(Ordering::SeqCst), 5);
    assert!(transport.statuses.lock().unwrap().is_empty());
}

struct DisplaySocket {
    http: reqwest::Client,
    session: String,
    origin: String,
    token: String,
    io: SocketIo,
    shutdown: CancellationToken,
    server: tokio::task::JoinHandle<()>,
}

impl DisplaySocket {
    async fn open(pool: &PgPool, fixture: &Fixture<'_>, encryption: Arc<Encryption>) -> Self {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        let shutdown = CancellationToken::new();
        let key = params::auth_key(pool, &encryption).await.unwrap();
        let email: String = sqlx::query_scalar("SELECT email FROM public.users WHERE id=$1")
            .bind(fixture.viewer)
            .fetch_one(pool)
            .await
            .unwrap();
        let token = token(fixture.viewer, &email, fixture.role, &key);
        let state = AppState {
            pool: pool.clone(),
            encryption: Some(encryption),
            secure_cookies: false,
            shutdown: shutdown.clone(),
        };
        let routes = inbox_router::routes()
            .merge(crate::app::chat::push_router::routes())
            .with_state(state.clone());
        let (router, io) =
            websocket::attach(routes, state, &origin, &crate::app::realtime::POLICIES);
        let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        let http = crate::app::llm::provider_resources::client().unwrap();
        let endpoint = format!("{origin}/socket.io/?EIO=4&transport=polling");
        let auth = format!(
            "40{}",
            json!({"token":token,"events":["chat.personal_message"]})
        );
        let mut session = None;
        'retry: for _ in 0..20 {
            let opened = http
                .get(&endpoint)
                .timeout(Duration::from_secs(5))
                .send()
                .await
                .unwrap()
                .error_for_status()
                .unwrap()
                .text()
                .await
                .unwrap();
            let engine: Value = serde_json::from_str(opened.strip_prefix('0').unwrap()).unwrap();
            let url = format!("{endpoint}&sid={}", engine["sid"].as_str().unwrap());
            post(&http, &url, &auth).await;
            loop {
                let packets = http
                    .get(&url)
                    .timeout(Duration::from_secs(5))
                    .send()
                    .await
                    .unwrap()
                    .error_for_status()
                    .unwrap()
                    .text()
                    .await
                    .unwrap();
                for packet in packets.split('\x1e') {
                    if packet.starts_with("40") {
                        session = Some(url);
                        break 'retry;
                    }
                    if packet.starts_with("44") {
                        assert!(
                            packet.contains("Realtime temporarily unavailable"),
                            "socket authentication rejected"
                        );
                        tokio::time::sleep(Duration::from_millis(50)).await;
                        continue 'retry;
                    }
                    if packet == "2" {
                        post(&http, &url, "3").await;
                    }
                }
            }
        }
        Self {
            http,
            session: session.expect("Socket.IO should attach"),
            origin,
            token,
            io,
            shutdown,
            server,
        }
    }

    async fn get(&self, path: &str) -> reqwest::Response {
        self.http
            .get(format!("{}{path}", self.origin))
            .timeout(Duration::from_secs(5))
            .bearer_auth(&self.token)
            .send()
            .await
            .unwrap()
    }

    async fn ack(&self, id: usize, event: &str, value: Value) {
        post(
            &self.http,
            &self.session,
            &format!("42{id}{}", json!([event, value])),
        )
        .await;
        let prefix = format!("43{id}");
        loop {
            let packets = self
                .http
                .get(&self.session)
                .timeout(Duration::from_secs(5))
                .send()
                .await
                .unwrap()
                .error_for_status()
                .unwrap()
                .text()
                .await
                .unwrap();
            for packet in packets.split('\x1e') {
                if let Some(result) = packet.strip_prefix(&prefix) {
                    assert_eq!(result, "[true]");
                    return;
                }
                if packet == "2" {
                    post(&self.http, &self.session, "3").await;
                }
            }
        }
    }

    async fn close(self) {
        self.shutdown.cancel();
        self.io.close().await;
        self.server.abort();
    }
}

async fn post(http: &reqwest::Client, url: &str, packet: &str) {
    http.post(url)
        .timeout(Duration::from_secs(5))
        .header("content-type", "text/plain;charset=UTF-8")
        .body(packet.to_owned())
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
}

#[tokio::test]
#[ignore = "requires the disposable PostgreSQL integration database after DbAdmin"]
async fn postgres_chat_push_worker_defers_a_missing_or_corrupt_identity_until_repaired() {
    let pool = test_pool().await;
    let fixture = Fixture::new(&pool).await;
    let master = std::env::var("ENCRYPTION_MASTER_KEY")
        .unwrap_or_else(|_| "synthetic legacy master passphrase 01".into());
    let encryption = Arc::new(Encryption::from_master_key(Some(&master), false).unwrap());
    let endpoint = encryption.encrypt("https://push.example.invalid/fixture");
    let public = SecretKey::from_slice(&[7; 32])
        .unwrap()
        .public_key()
        .to_encoded_point(false);
    sqlx::query("UPDATE public.chat_push_subscriptions SET endpoint_encrypted=$2,p256dh_encrypted=$3,auth_encrypted=$4 WHERE id=$1")
        .bind(fixture.device).bind(&endpoint).bind(encryption.encrypt(&URL_SAFE_NO_PAD.encode(public.as_bytes())))
        .bind(encryption.encrypt(&URL_SAFE_NO_PAD.encode([0xA3;16]))).execute(&pool).await.unwrap();
    let identity: String =
        sqlx::query_scalar("SELECT value FROM public.params WHERE name='WEB_PUSH_VAPID_KEYS'")
            .fetch_one(&pool)
            .await
            .unwrap();
    let sockets = DisplaySocket::open(&pool, &fixture, encryption.clone()).await;
    let before = sockets
        .get("/api/chat/push/configuration")
        .await
        .json::<Value>()
        .await
        .unwrap();
    assert_eq!(before["available"], true);
    let worker = Worker::new(pool.clone(), encryption);
    let transport = PushFixture {
        statuses: Mutex::new(VecDeque::from([StatusCode::CREATED])),
        calls: AtomicUsize::new(0),
    };
    let absent = |_, _| false;
    let mut producer = pool.begin().await.unwrap();
    let message = fixture.append(&mut producer, fixture.sender, true).await;
    assert_eq!(
        push_delivery::enqueue(&mut producer, fixture.room, message)
            .await
            .unwrap(),
        1
    );
    producer.commit().await.unwrap();
    let id: Uuid =
        sqlx::query_scalar("SELECT id FROM public.chat_push_deliveries WHERE message_id=$1")
            .bind(message)
            .fetch_one(&pool)
            .await
            .unwrap();
    fixture.make_due(id).await;

    sqlx::query("UPDATE public.params SET value='synthetic corrupted identity' WHERE name='WEB_PUSH_VAPID_KEYS'")
        .execute(&pool).await.unwrap();
    let config = sockets.get("/api/chat/push/configuration").await;
    assert_eq!(config.status(), StatusCode::OK);
    assert_eq!(
        config.json::<Value>().await.unwrap(),
        json!({"available":false,"public_key":""})
    );
    assert_eq!(
        sockets.get("/api/chat/inbox").await.status(),
        StatusCode::OK
    );
    let rejected = sockets
        .http
        .post(format!("{}/api/chat/push/subscriptions", sockets.origin))
        .bearer_auth(&sockets.token)
        .json(
            &json!({"endpoint":"https://push.example.invalid/attachment-no-update",
            "keys":{"p256dh":"synthetic","auth":"synthetic"}}),
        )
        .send()
        .await
        .unwrap();
    assert_eq!(rejected.status(), StatusCode::SERVICE_UNAVAILABLE);
    assert!(worker.claim_batch().await.unwrap().is_empty());
    let corrupted: String =
        sqlx::query_scalar("SELECT value FROM public.params WHERE name='WEB_PUSH_VAPID_KEYS'")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(corrupted, "synthetic corrupted identity");

    sqlx::query("DELETE FROM public.params WHERE name='WEB_PUSH_VAPID_KEYS'")
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        sockets
            .get("/api/chat/push/configuration")
            .await
            .json::<Value>()
            .await
            .unwrap()["available"],
        false
    );
    assert!(worker.claim_batch().await.unwrap().is_empty());
    let present: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT FROM public.params WHERE name='WEB_PUSH_VAPID_KEYS')",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert!(!present);
    assert_eq!(fixture.state(id).await, ("pending".to_owned(), 0, None));

    save_identity(&pool, &identity).await;
    let first = worker
        .claim_batch()
        .await
        .unwrap()
        .into_iter()
        .find(|attempt| attempt.id == id)
        .unwrap();
    save_identity(&pool, "synthetic corrupted identity between lease and send").await;
    worker.process(&first, &absent, &transport).await.unwrap();
    assert_eq!(fixture.state(id).await, ("pending".to_owned(), 0, None));
    assert_eq!(transport.calls.load(Ordering::SeqCst), 0);

    save_identity(&pool, &identity).await;
    assert_eq!(
        sockets
            .get("/api/chat/push/configuration")
            .await
            .json::<Value>()
            .await
            .unwrap(),
        before
    );
    fixture.make_due(id).await;
    let resumed = worker
        .claim_batch()
        .await
        .unwrap()
        .into_iter()
        .find(|attempt| attempt.id == id)
        .unwrap();
    assert_eq!(resumed.attempts, 1);
    worker.process(&resumed, &absent, &transport).await.unwrap();
    assert_eq!(fixture.state(id).await.0, "sent");
    assert_eq!(transport.calls.load(Ordering::SeqCst), 1);
    let retained: (String, bool) = sqlx::query_as(
        "SELECT endpoint_encrypted,enabled FROM public.chat_push_subscriptions WHERE id=$1",
    )
    .bind(fixture.device)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert!(retained.0 == endpoint && retained.1);
    sockets.close().await;
}

async fn save_identity(pool: &PgPool, sealed: &str) {
    sqlx::query(
        "INSERT INTO public.params (name,value) VALUES ('WEB_PUSH_VAPID_KEYS',$1)
        ON CONFLICT(name) DO UPDATE SET value=excluded.value",
    )
    .bind(sealed)
    .execute(pool)
    .await
    .unwrap();
}
