use std::time::Duration;
use sqlx::postgres::PgListener;
use tokio::sync::Notify;

use super::*;
use futures_util::SinkExt;
use sha2::{Digest, Sha256};
use tokio::{net::TcpStream, time::timeout};
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream, connect_async, tungstenite::Message};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

// Test projection for the wire shape of a historical Work live message. No
// application producer or policy is changed by this transport qualification.
static PRIVATE_PROJECTIONS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
const SUBJECT: &str = "agent_run";
const EVENT: &str = "agent_run.event";
const PRIVILEGES: &[&str] = &["WORK_ACCESS"];
static WORK_FIXTURE: Registry = Registry {
    rooms: &[RoomPolicy {
        kind: "TaskRunRoom",
        subject: SUBJECT,
        privileges: PRIVILEGES,
        allow: can_read_work,
        displayed_only: false,
        joined_only: true,
        joined_actions: &[],
    }],
    events: &[EventPolicy {
        subject: SUBJECT,
        privileges: PRIVILEGES,
        allow: project_work_progress,
        explicit_subscription: &[],
    }],
    other_subjects: &[],
    notification_subjects: &[],
    private_notices: &[],
};

#[test]
fn subscriptions_and_room_names_are_authorized_without_size_quotas() {
    let name = format!("TaskRunRoom:{}", "a".repeat(513));
    assert!(WORK_FIXTURE.room(&name).is_some());
    assert!(WORK_FIXTURE.room("TaskRunRoom:").is_none());
    let events = (0..129)
        .map(|i| json!(format!("{SUBJECT}.event_{i}")))
        .collect();
    assert_eq!(
        WORK_FIXTURE
            .subscriptions(&Value::Array(events))
            .unwrap()
            .len(),
        129
    );
    let overhead = encode_notice(EVENT, None, json!("")).unwrap().len();
    let data = "x".repeat(7999 - overhead);
    assert_eq!(encode_notice(EVENT, None, json!(data)).unwrap().len(), 7999);
    assert!(encode_notice(EVENT, None, json!(data + "x")).is_err());
}

fn can_read_work<'a>(
    pool: &'a PgPool,
    actor: &'a Actor,
    resource: &'a str,
) -> BoxFuture<'a, Result<bool, sqlx::Error>> {
    Box::pin(async move {
        let Ok(id) = Uuid::parse_str(resource) else {
            return Ok(false);
        };
        sqlx::query_scalar(
            "SELECT EXISTS(SELECT FROM public.work w JOIN public.agents a ON a.id=w.agent_id
             WHERE w.id=$1 AND a.user_id=$2 AND a.deleted_at IS NULL AND w.deleted_at IS NULL)",
        )
        .bind(id)
        .bind(actor.user.id)
        .fetch_one(pool)
        .await
    })
}

fn project_work_progress<'a>(
    pool: &'a PgPool,
    actor: &'a Actor,
    action: &'a str,
    resource: Option<&'a str>,
    data: &'a Value,
) -> BoxFuture<'a, Result<Option<Value>, sqlx::Error>> {
    Box::pin(async move {
        if resource.is_none() && data.is_null() {
            PRIVATE_PROJECTIONS.fetch_add(1, Ordering::Relaxed);
        }
        let Some(id) = data["task_id"]
            .as_str()
            .filter(|id| Some(*id) == resource)
            .and_then(|id| Uuid::parse_str(id).ok())
        else {
            return Ok(None);
        };
        if action != "event" {
            return Ok(None);
        }
        // Re-read the authorized long projection after the transaction commits.
        sqlx::query_scalar(
            "SELECT w.execution_result FROM public.work w JOIN public.agents a ON a.id=w.agent_id
             WHERE w.id=$1 AND a.user_id=$2 AND a.deleted_at IS NULL AND w.deleted_at IS NULL",
        )
        .bind(id)
        .bind(actor.user.id)
        .fetch_optional(pool)
        .await
    })
}

async fn credential(pool: &PgPool) -> (i32, String) {
    let marker = Uuid::new_v4().simple().to_string();
    let user: i32 = sqlx::query_scalar(
        "INSERT INTO public.users(email,hashed_password,is_active) VALUES($1,'synthetic',TRUE) RETURNING id",
    )
    .bind(format!("socket-{marker}@example.invalid"))
    .fetch_one(pool)
    .await
    .unwrap();
    let role: i32 = sqlx::query_scalar("INSERT INTO public.roles(code) VALUES($1) RETURNING id")
        .bind(&marker)
        .fetch_one(pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO public.assignments(user_id,role_id,is_default) VALUES($1,$2,true)")
        .bind(user)
        .bind(role)
        .execute(pool)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO public.role_privileges(role_id,privilege_id)
         SELECT $1,id FROM public.privileges WHERE code='WORK_ACCESS'",
    )
    .bind(role)
    .execute(pool)
    .await
    .unwrap();
    let token = format!("ut_{marker}");
    sqlx::query(
        "INSERT INTO public.user_tokens(user_id,token_encrypted,token_hash,enabled)
         VALUES($1,'synthetic',$2,true)",
    )
    .bind(user)
    .bind(hex::encode(Sha256::digest(token.as_bytes())))
    .execute(pool)
    .await
    .unwrap();
    (user, token)
}

pub(crate) type Wire = WebSocketStream<MaybeTlsStream<TcpStream>>;

pub(crate) async fn packet(socket: &mut Wire) -> String {
    timeout(Duration::from_secs(5), async {
        loop {
            let message = socket.next().await.unwrap().unwrap();
            match message {
                Message::Text(text) if text == "2" => {
                    // Engine.IO can start its heartbeat before Socket.IO ACKs
                    // the namespace, unlike a raw WebSocket application ping.
                    socket.send(Message::Text("3".into())).await.unwrap();
                }
                Message::Text(text) => return text.to_string(),
                Message::Ping(_) | Message::Pong(_) => {}
                other => panic!("Expected an Engine.IO text packet, received {other:?}"),
            }
        }
    })
    .await
    .unwrap()
}

pub(crate) async fn connect(base: &str, token: &str, event: &str) -> Wire {
    for _ in 0..15 {
        let (mut socket, _) = connect_async(base).await.unwrap();
        assert!(packet(&mut socket).await.starts_with('0'));
        socket
            .send(Message::Text(
                format!("40{}", json!({"token":token,"events":[event]})).into(),
            ))
            .await
            .unwrap();
        let reply = packet(&mut socket).await;
        if reply.starts_with("40") {
            assert!(packet(&mut socket).await.starts_with("42[\"welcome\""));
            return socket;
        }
        assert!(
            reply.contains("Realtime temporarily unavailable"),
            "Unexpected Socket.IO reply: {reply}"
        );
        tokio::time::sleep(Duration::from_millis(40)).await;
    }
    panic!("Socket.IO relay never connected");
}

async fn join_work(socket: &mut Wire, room: &str, allowed: bool) {
    socket
        .send(Message::Text(
            format!("421{}", json!(["room.join",{"room":room}])).into(),
        ))
        .await
        .unwrap();
    loop {
        let received = packet(socket).await;
        if let Some(ack) = received.strip_prefix("431") {
            assert_eq!(
                serde_json::from_str::<Value>(ack).unwrap(),
                json!([allowed])
            );
            break;
        }
        assert!(received.starts_with("42[\"welcome\""));
    }
}

#[tokio::test]
#[ignore = "requires the synchronized disposable Rust integration database"]
async fn postgres_websocket_long_work_projection_uses_a_bounded_notice_and_live_room_scope() {
    let pool = PgPool::connect(&std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL").unwrap())
        .await
        .unwrap();
    assert_eq!(
        sqlx::query_scalar::<_, String>("SELECT current_database()")
            .fetch_one(&pool)
            .await
            .unwrap(),
        "rust_test"
    );
    let (owner, owner_token) = credential(&pool).await;
    let (other, other_token) = credential(&pool).await;
    let work = Uuid::new_v4();
    let room = format!("TaskRunRoom:{work}");
    let run = Uuid::new_v4();
    // Four messages at the historical cumulative snapshot cap exceed the PG
    // notification limit.
    let chunk = "界".repeat(4_000);
    let messages: Vec<_> = (0..4)
        .map(|_| json!({"type":"text","content":chunk}))
        .collect();
    let projection = json!({"task_id":work,"run_id":run,"kind":"message","sequence":1,
        "snapshot":{"run_id":run,"sequence":1,"result":{"messages":messages,"prompt":"",
            "system_prompt":"","result":"","execution_time":0,"cost":0,"tools_used":[],"success":true}}});
    let mut tx = pool.begin().await.unwrap();
    let rejected = notify(&mut tx, EVENT, Some(&room), projection.clone()).await;
    assert!(
        matches!(rejected, Err(sqlx::Error::Encode(_))),
        "oversized notices must not report successful publication"
    );
    tx.rollback().await.unwrap();

    let agent = sqlx::query_scalar::<_, i32>(
        "WITH title AS (INSERT INTO public.titles(label,gender) VALUES('Synthetic','N') RETURNING id)
         INSERT INTO public.agents(code,user_id,title_id,first_name,last_name)
         SELECT $1,$2,id,'Synthetic','Live Work' FROM title RETURNING id",
    )
    .bind(work.simple().to_string()).bind(owner).fetch_one(&pool).await.unwrap();
    sqlx::query(
        "INSERT INTO public.work(id,label,ai,cost,agent_id,requester_user_id,execution_result)
         VALUES($1,'Synthetic live Work',false,0,$2,$3,$4)",
    )
    .bind(work)
    .bind(agent)
    .bind(owner)
    .bind(&projection)
    .execute(&pool)
    .await
    .unwrap();

    let stop = CancellationToken::new();
    let state = AppState {
        pool: pool.clone(),
        encryption: None,
        secure_cookies: false,
        shutdown: stop.clone(),
    };
    let principal = Actor::authenticate(&state, &HeaderMap::new(), &owner_token)
        .await
        .map_err(|error| error.into_response().status())
        .unwrap();
    assert_eq!(principal.user.id, owner);
    let worker = Arc::new(Notify::new());
    let (router, io) = attach_with_wakeups(
        Router::new(),
        state,
        "https://example.invalid",
        &WORK_FIXTURE,
        vec![Wakeup::Notice("test.worker", worker.clone())],
    );
    timeout(Duration::from_secs(5), worker.notified()).await.unwrap();
    let server = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!(
        "ws://{}/socket.io/?EIO=4&transport=websocket",
        server.local_addr().unwrap()
    );
    let shutdown = stop.clone();
    let handle = tokio::spawn(async move {
        axum::serve(server, router)
            .with_graceful_shutdown(shutdown.cancelled_owned())
            .await
            .unwrap();
    });
    let mut allowed = connect(&base, &owner_token, EVENT).await;
    let mut denied = connect(&base, &other_token, EVENT).await;
    join_work(&mut allowed, &room, true).await;
    join_work(&mut denied, &room, false).await;

    // Commit a worker signal first. Receipt of the following public event
    // proves that the relay has already handled the private one.
    let mut tx = pool.begin().await.unwrap();
    notify(&mut tx, EVENT, None, Value::Null).await.unwrap();
    tx.commit().await.unwrap();
    let mut witness = PgListener::connect_with(&pool).await.unwrap();
    witness.listen(CHANNEL).await.unwrap();
    // Check delivery order across a batch boundary. A failed operation
    // must publish none of its earlier chunks.
    let ordered = (0..257).map(|i| json!({"sequence":i})).collect::<Vec<_>>();
    let mut invalid = ordered.clone();
    invalid.push(projection.clone());
    let mut tx = pool.begin().await.unwrap();
    assert!(matches!(notify_many(&mut tx, "batch.wake", None, invalid).await, Err(sqlx::Error::Encode(_))));
    tx.rollback().await.unwrap();
    let mut tx = pool.begin().await.unwrap();
    notify_many(&mut tx, "batch.wake", None, ordered.clone()).await.unwrap();
    notify_batch(&mut tx, vec![
        ("batch.first", Some("room-a".into()), json!({"part":1})),
        ("batch.next", Some("room-b".into()), json!({"part":2})),
    ]).await.unwrap();
    tx.commit().await.unwrap();
    timeout(Duration::from_secs(5), async {
        for expected in ordered {
            let item = witness.recv().await.unwrap();
            let received: Value = serde_json::from_str(item.payload()).unwrap();
            assert_eq!(received, json!({"name":"batch.wake","room":null,"data":expected}));
        }
        for (name, room, part) in [("batch.first", "room-a", 1), ("batch.next", "room-b", 2)] {
            let item = witness.recv().await.unwrap();
            let received: Value = serde_json::from_str(item.payload()).unwrap();
            assert_eq!(received, json!({"name":name,"room":room,"data":{"part":part}}));
        }
    }).await.unwrap();

    // A public projection can wait for a lock. A later private signal must
    // still reach its worker, without bypassing the room authorization.
    let mut blocked = pool.begin().await.unwrap();
    sqlx::query("LOCK TABLE public.work IN ACCESS EXCLUSIVE MODE")
        .execute(&mut *blocked).await.unwrap();
    let mut tx = pool.begin().await.unwrap();
    notify(&mut tx, EVENT, Some(&room), json!({"task_id":work}))
        .await
        .unwrap();
    notify(&mut tx, "test.worker", None, Value::Null).await.unwrap();
    assert!(
        timeout(Duration::from_millis(100), allowed.next())
            .await
            .is_err()
    );
    tx.commit().await.unwrap();
    let notification = timeout(Duration::from_secs(5), witness.recv())
        .await
        .unwrap()
        .unwrap();
    let internal: Value = serde_json::from_str(notification.payload()).unwrap();
    assert_eq!(
        internal,
        json!({"name":EVENT,"room":room,"data":{"task_id":work}})
    );
    timeout(Duration::from_secs(5), worker.notified())
        .await.expect("a locked client projection must not stall workers");
    blocked.rollback().await.unwrap();
    let wire = packet(&mut allowed).await;
    let wire: Value = serde_json::from_str(wire.strip_prefix("42").unwrap()).unwrap();
    assert_eq!(wire[0], EVENT);
    assert_eq!(PRIVATE_PROJECTIONS.load(Ordering::Relaxed), 0);
    assert!(wire[1]["data"] == projection);
    assert!(
        timeout(Duration::from_millis(250), denied.next())
            .await
            .is_err()
    );

    sqlx::query("UPDATE public.agents SET user_id=$1 WHERE id=$2")
        .bind(other)
        .bind(agent)
        .execute(&pool)
        .await
        .unwrap();
    let mut tx = pool.begin().await.unwrap();
    notify(&mut tx, EVENT, Some(&room), json!({"task_id":work}))
        .await
        .unwrap();
    tx.commit().await.unwrap();
    assert!(
        timeout(Duration::from_millis(250), allowed.next())
            .await
            .is_err()
    );
    assert!(
        timeout(Duration::from_millis(250), denied.next())
            .await
            .is_err()
    );
    join_work(&mut denied, &room, true).await;
    let mut tx = pool.begin().await.unwrap();
    notify(&mut tx, EVENT, Some(&room), json!({"task_id":work}))
        .await
        .unwrap();
    tx.commit().await.unwrap();
    let wire = packet(&mut denied).await;
    let wire: Value = serde_json::from_str(wire.strip_prefix("42").unwrap()).unwrap();
    assert!(wire[1]["data"] == projection);

    drop((allowed, denied, witness));
    io.close().await;
    stop.cancel();
    handle.await.unwrap();
}
