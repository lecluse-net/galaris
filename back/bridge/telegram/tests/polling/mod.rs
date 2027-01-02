use std::{
    collections::VecDeque,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
};

use axum::{
    Json, Router,
    extract::{Request, State},
    http::StatusCode,
    routing::post,
};
use serde_json::{Value, json};

use super::{Authority, BotApi, BotIdentity, Error, Incoming, Journal, Policy, poll_once};

const NOW: i64 = 70_000;
const TOKEN: &str = "123456:synthetic_token_only";

#[derive(Default)]
struct Log {
    requests: Vec<(String, Value)>,
    batches: VecDeque<(Vec<Value>, bool)>,
    cursor: Option<i64>,
    messages: Vec<Incoming>,
    fail_next: bool,
    revoke_on_identity: bool,
    deliveries: VecDeque<(StatusCode, Value)>,
}

#[derive(Clone, Default)]
struct Fixture {
    revoked: Arc<AtomicBool>,
    log: Arc<Mutex<Log>>,
}

impl Authority for Fixture {
    async fn check(&self) -> Result<(), Error> {
        if self.revoked.load(Ordering::SeqCst) {
            Err(Error::NoLongerAuthorized)
        } else {
            Ok(())
        }
    }
}

impl Journal for Fixture {
    async fn commit(
        &self,
        expected: Option<i64>,
        next: i64,
        input: Option<Incoming>,
    ) -> Result<(), Error> {
        self.check().await?;
        let mut log = self.log.lock().unwrap();
        if log.cursor != expected {
            return Err(Error::CursorMoved);
        }
        if std::mem::take(&mut log.fail_next) {
            return Err(Error::Journal);
        }
        if let Some(input) = input {
            if !log
                .messages
                .iter()
                .any(|message| message.remote_message_id == input.remote_message_id)
            {
                log.messages.push(input);
            }
        }
        log.cursor = Some(next);
        Ok(())
    }
}

fn user(id: i64, is_bot: bool) -> Value {
    json!({"id":id,"first_name":"Synthetic","last_name":"User","username":"ProofBot","is_bot":is_bot})
}

fn update(id: i64, room: i64, kind: &str, sender: i64, text: &str) -> Value {
    json!({"update_id":id,"message":{"message_id":17,"date":NOW-1,"chat":{"id":room,"type":kind,"title":"Synthetic room"},"from":user(sender,false),"text":text}})
}

async fn server(State(fixture): State<Fixture>, request: Request) -> (StatusCode, Json<Value>) {
    let path = request.uri().path().to_owned();
    assert!(path.starts_with(&format!("/bot{TOKEN}/")));
    let body = axum::body::to_bytes(request.into_body(), 32 * 1024)
        .await
        .unwrap();
    let value = serde_json::from_slice(&body).unwrap();
    let mut log = fixture.log.lock().unwrap();
    log.requests.push((path.clone(), value));
    let result = if path.ends_with("/sendMessage") {
        let (status, body) = log.deliveries.pop_front().expect("unexpected sendMessage");
        return (status, Json(body));
    } else if path.ends_with("/getMe") {
        if log.revoke_on_identity {
            fixture.revoked.store(true, Ordering::SeqCst);
        }
        user(123_456, true)
    } else if path.ends_with("/deleteWebhook") {
        json!(true)
    } else {
        assert!(path.ends_with("/getUpdates"));
        let (batch, revoke) = log.batches.pop_front().unwrap_or_default();
        if revoke {
            fixture.revoked.store(true, Ordering::SeqCst);
        }
        json!(batch)
    };
    (StatusCode::OK, Json(json!({"ok":true,"result":result})))
}

#[tokio::test]
#[cfg(galaris_server)]
async fn telegram_timeout_never_resends_and_allows_the_requested_poll() {
    use std::time::Duration;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let api = BotApi::at(&format!("http://{}/", listener.local_addr().unwrap()), TOKEN).unwrap();
    let (tx, mut calls) = tokio::sync::mpsc::unbounded_channel();
    let router = Router::new().fallback(post(move |request: Request| {
        tx.send(request.uri().path().rsplit('/').next().unwrap().to_owned()).unwrap();
        async {
            tokio::time::sleep(Duration::from_millis(500)).await;
            Json(json!({"ok":true,"result":[]}))
        }
    }));
    let task = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    let fixture = Fixture::default();
    crate::core::settings::TEST_CONTROL_TIMEOUT.scope(Some(Duration::from_millis(250)), async {
        assert!(matches!(api.send_text(&fixture, -3, "synthetic", None).await, Err(Error::DeliveryUnknown)));
        assert!(api.updates(&fixture, None, 1).await.unwrap().is_empty());
    }).await;
    assert_eq!(calls.try_recv().unwrap(), "sendMessage");
    assert_eq!(calls.try_recv().unwrap(), "getUpdates");
    assert!(calls.try_recv().is_err());
    task.abort();
}

#[tokio::test]
async fn telegram_text_send_retries_only_explicit_rate_limit_and_verifies_receipt() {
    let fixture = Fixture::default();
    let (api, server) = api(fixture.clone()).await;
    let accepted = |chat| {
        json!({"ok":true,"result":{
            "chat":{"id":chat},"date":NOW,"message_id":50,"from":user(123_456,true)
        }})
    };
    fixture.log.lock().unwrap().deliveries.extend([
        (
            StatusCode::TOO_MANY_REQUESTS,
            json!({"ok":false,"error_code":429,"parameters":{"retry_after":0}}),
        ),
        (StatusCode::OK, accepted(-3)),
        (StatusCode::SERVICE_UNAVAILABLE, json!({"ok":false})),
        (StatusCode::OK, accepted(-4)),
    ]);
    let receipt = api
        .send_text(&fixture, -3, "réponse synthétique", Some(17))
        .await
        .unwrap();
    assert_eq!((receipt.message_id, receipt.timestamp), (50, NOW));
    assert!(matches!(
        api.send_text(&fixture, -3, "second", None).await,
        Err(Error::DeliveryUnknown)
    ));
    {
        let log = fixture.log.lock().unwrap();
        assert_eq!(log.requests.len(), 3);
        assert_eq!(
            log.requests[0].1,
            json!({"chat_id":-3,"text":"réponse synthétique","reply_parameters":{"message_id":17}})
        );
        assert_eq!(log.requests[0].1, log.requests[1].1);
        assert!(log.requests[2].1.get("reply_parameters").is_none());
    }
    assert!(matches!(
        api.send_text(&fixture, -3, "mismatched receipt", None)
            .await,
        Err(Error::DeliveryUnknown)
    ));
    fixture.revoked.store(true, Ordering::SeqCst);
    assert!(matches!(
        api.send_text(&fixture, -3, "not authorized", None).await,
        Err(Error::NoLongerAuthorized)
    ));
    assert_eq!(fixture.log.lock().unwrap().requests.len(), 4);
    server.abort();
}

async fn api(fixture: Fixture) -> (BotApi, tokio::task::JoinHandle<()>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let router = Router::new().fallback(post(server)).with_state(fixture);
    let task = tokio::spawn(async move {
        axum::serve(listener, router).await.unwrap();
    });
    (
        BotApi::at(&format!("http://{address}/"), TOKEN).unwrap(),
        task,
    )
}

#[tokio::test]
async fn telegram_identity_is_discarded_if_the_account_changes_during_get_me() {
    let fixture = Fixture::default();
    fixture.log.lock().unwrap().revoke_on_identity = true;
    let (api, server) = api(fixture.clone()).await;
    assert!(matches!(
        api.get_me(&fixture).await,
        Err(Error::NoLongerAuthorized)
    ));
    assert_eq!(fixture.log.lock().unwrap().requests.len(), 1);
    server.abort();
}

#[tokio::test]
async fn telegram_poll_acknowledges_only_persisted_cursor_and_rechecks_revocation() {
    let fixture = Fixture::default();
    let (api, server) = api(fixture.clone()).await;
    let bot = api.get_me(&fixture).await.unwrap();
    assert_eq!(
        bot.diagnostic(),
        ("123456".to_owned(), "@ProofBot".to_owned())
    );
    let mut unnamed = user(123_456, true);
    unnamed["username"] = Value::Null;
    let unnamed: BotIdentity = serde_json::from_value(unnamed).unwrap();
    assert_eq!(unnamed.diagnostic().1, "Synthetic User");
    api.prepare_polling(&fixture).await.unwrap();
    let policy = Policy::new("20; 21", "-33", true, 300, 20_000_000).unwrap();
    let mut old = update(12, 20, "private", 20, "too old");
    old["message"]["date"] = json!(NOW - 301);
    let allowed = update(10, 20, "private", 20, "@proofbot: hello");
    let disallowed = update(11, -34, "supergroup", 20, "@ProofBot hi");
    let redelivery = update(13, 20, "private", 20, "not a second receipt");
    let after_revoked = update(14, 21, "private", 21, "must not arrive");
    {
        let mut log = fixture.log.lock().unwrap();
        log.batches.extend([
            (vec![allowed.clone()], false),
            (vec![disallowed, old, allowed.clone()], false),
            (vec![allowed, redelivery], false),
            (vec![after_revoked], true),
        ]);
        log.fail_next = true;
    }
    assert_eq!(
        poll_once(&api, &fixture, &bot, &policy, None, 30, || NOW).await,
        Err(Error::Journal)
    );
    assert_eq!(fixture.log.lock().unwrap().cursor, None);
    assert_eq!(
        poll_once(&api, &fixture, &bot, &policy, None, 30, || NOW).await,
        Ok(Some(13))
    );
    assert_eq!(
        poll_once(&api, &fixture, &bot, &policy, Some(13), 30, || NOW).await,
        Ok(Some(14))
    );
    assert_eq!(
        poll_once(&api, &fixture, &bot, &policy, Some(14), 30, || NOW).await,
        Err(Error::NoLongerAuthorized)
    );
    // Even an empty response is stale if the account changed while waiting.
    fixture.revoked.store(false, Ordering::SeqCst);
    fixture.log.lock().unwrap().batches.push_back((Vec::new(), true));
    assert_eq!(
        poll_once(&api, &fixture, &bot, &policy, Some(14), 30, || NOW).await,
        Err(Error::NoLongerAuthorized)
    );
    let log = fixture.log.lock().unwrap();
    assert_eq!(log.messages.len(), 1);
    assert_eq!(log.messages[0].remote_message_id, "20:17");
    assert_eq!(log.messages[0].text, "hello");
    assert_eq!(log.cursor, Some(14));
    assert_eq!(log.requests[1].1, json!({"drop_pending_updates":false}));
    assert_eq!(
        log.requests[2].1,
        json!({"timeout":30,"limit":100,"allowed_updates":["message","edited_message"]})
    );
    assert_eq!(log.requests[2].1, log.requests[3].1);
    assert_eq!(log.requests[4].1["offset"], 13);
    assert_eq!(log.requests[5].1["offset"], 14);
    server.abort();
}

#[tokio::test]
async fn telegram_settles_album_from_pending_cursor_and_filters_attachments() {
    let fixture = Fixture::default();
    let (api, server) = api(fixture.clone()).await;
    let bot = api.get_me(&fixture).await.unwrap();
    let policy = Policy::new("20", "-33", true, 300, 10).unwrap();
    let mut first = update(10, -33, "supergroup", 20, "");
    first["message"]["media_group_id"] = json!("synthetic_album");
    first["message"]["photo"] = json!([
        {"file_id":"tiny_photo","file_unique_id":"tiny","file_size":1},
        {"file_id":"photo","file_unique_id":"photo","file_size":10}
    ]);
    let mut second = update(11, -33, "supergroup", 20, "");
    second["message"]["message_id"] = json!(18);
    second["message"]["media_group_id"] = json!("synthetic_album");
    second["message"]["caption"] = json!("préfixe@ProofBot @PROOFBOT, synthétique");
    second["message"]["reply_to_message"] = json!({"message_id":15});
    second["message"]["document"] = json!({"file_id":"large","file_unique_id":"large_pdf","file_size":11,"mime_type":"application/pdf"});
    let mut oversized = second.clone();
    oversized["update_id"] = json!(12);
    oversized["message"]["message_id"] = json!(19);
    oversized["message"]["media_group_id"] = Value::Null;
    let mut missing = oversized.clone();
    missing["update_id"] = json!(13);
    missing["message"]["message_id"] = json!(20);
    missing["message"]["document"] = json!({"file_unique_id":"missing_provider_id"});
    fixture.log.lock().unwrap().batches.extend([
        (vec![first.clone()], false),
        (vec![first.clone(), second.clone(), oversized, missing], false),
        (vec![first, second], false),
    ]);
    assert_eq!(
        poll_once(&api, &fixture, &bot, &policy, None, 30, || NOW).await,
        Ok(Some(14))
    );
    let log = fixture.log.lock().unwrap();
    assert_eq!(log.messages.len(), 3);
    let message = &log.messages[0];
    assert!(message.directed);
    for caption in &log.messages[1..] {
        assert!(caption.files.is_empty() && caption.omitted_attachment);
        assert_eq!(caption.text, message.text);
    }
    assert_eq!(message.text, "préfixe@ProofBot  synthétique");
    assert_eq!(message.reply_to.as_deref(), Some("-33:15"));
    assert_eq!(message.remote_message_id, "-33:18");
    assert_eq!(message.files.len(), 1);
    assert_eq!(message.files[0].id, "photo");
    assert_eq!(message.files[0].kind, "image");
    assert_eq!(log.requests[2].1["offset"], 10);
    assert_eq!(log.requests[3].1["offset"], 10);
    assert_eq!(log.requests[2].1["timeout"], 0);
    server.abort();
}

#[tokio::test]
async fn telegram_accepts_a_large_envelope_and_defers_to_the_bot_api_for_token_length() {
    assert!(BotApi::at("https://bot.invalid", &format!("123:{}", "a".repeat(300))).is_ok());
    let fixture = Fixture::default();
    let (api, server) = api(fixture.clone()).await;
    let bot = api.get_me(&fixture).await.unwrap();
    let policy = Policy::new("20", "-33", true, 0, 1000).unwrap();
    let mut observation = update(120, -33, "group", 20, "@ProofBot Hello");
    observation["message"]["extra"] = json!("x".repeat(16 * 1024 * 1024 + 1));
    let mut batch = vec![observation];
    batch.extend((121..=220).map(|id| json!({"update_id":id})));
    fixture
        .log
        .lock()
        .unwrap()
        .batches
        .push_back((batch, false));
    assert_eq!(
        poll_once(&api, &fixture, &bot, &policy, None, 30, || NOW).await,
        Ok(Some(221))
    );
    let log = fixture.log.lock().unwrap();
    assert_eq!(log.messages.len(), 1);
    assert!(log.messages[0].directed);
    assert!(!log.messages[0].direct);
    server.abort();
}
