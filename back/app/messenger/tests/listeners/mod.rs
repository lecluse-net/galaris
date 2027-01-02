use super::*;
use axum::{
    Json, Router,
    extract::{OriginalUri, State},
    routing::post,
};
use serde_json::{Value, json};
use std::sync::atomic::{AtomicUsize, Ordering};
use tokio::{sync::mpsc, time::timeout};
use uuid::Uuid;

const TOKEN: &str = "123456:synthetic_listener";
const ROTATED: &str = "123456:synthetic_rotated";

struct Peer {
    events: mpsc::UnboundedSender<(bool, Option<i64>)>,
    rotated_polls: AtomicUsize,
}

async fn remote(
    State(peer): State<Arc<Peer>>,
    OriginalUri(uri): OriginalUri,
    Json(body): Json<Value>,
) -> Json<Value> {
    let path = uri.path();
    let rotated = path.starts_with(&format!("/bot{ROTATED}/"));
    assert!(rotated || path.starts_with(&format!("/bot{TOKEN}/")));
    let result = if path.ends_with("/getMe") {
        json!({"id":123456,"first_name":"Synthetic bot","is_bot":true,"username":"ProofBot"})
    } else if path.ends_with("/deleteWebhook") {
        assert_eq!(body["drop_pending_updates"], false);
        json!(true)
    } else {
        assert!(path.ends_with("/getUpdates"));
        let offset = body["offset"].as_i64();
        peer.events.send((rotated, offset)).unwrap();
        if rotated {
            if peer.rotated_polls.fetch_add(1, Ordering::SeqCst) != 0 {
                return Json(json!({"ok":false,"error_code":401}));
            }
            json!([])
        } else if offset.is_some() {
            // Hold the long poll across credential rotation and shutdown.
            sleep(Duration::from_secs(30)).await;
            json!([])
        } else {
            json!([{"update_id":10,"message":{
                "message_id":17,"date":chrono::Utc::now().timestamp(),
                "chat":{"id":20,"type":"private","first_name":"Synthetic"},
                "from":{"id":20,"first_name":"Synthetic","is_bot":false},"text":"Synthetic listener"
            }}])
        }
    };
    Json(json!({"ok":true,"result":result}))
}

#[tokio::test]
async fn listener_failure_waits_for_retry_or_configuration_change() {
    let mut listeners = Running::new();
    let accounts = |byte| {
        BTreeMap::from([(
            1,
            Account {
                scope: Scope {
                    connection_id: 1,
                    agent_id: 2,
                    service_id: 3,
                    protocol: "telegram",
                },
                fingerprint: vec![byte],
            },
        )])
    };
    reconcile(&mut listeners, accounts(1), |_| tokio::spawn(async {})).await;
    while !listeners[&1].task.as_ref().unwrap().is_finished() {
        tokio::task::yield_now().await;
    }
    for _ in 0..2 {
        reconcile(&mut listeners, accounts(1), |_| {
            panic!("retry must honor the cooldown")
        })
        .await;
    }
    assert!(listeners[&1].retry > Instant::now());
    reconcile(&mut listeners, accounts(2), |_| {
        tokio::spawn(std::future::pending())
    })
    .await;
    assert!(listeners[&1].task.is_some());
    reconcile(&mut listeners, Accounts::new(), |_| unreachable!()).await;
    assert!(listeners.is_empty());
}

#[tokio::test]
#[ignore = "requires synchronized disposable PostgreSQL rust_test"]
async fn postgres_messenger_listeners_reconcile_and_resume_telegram() {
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
    let encryption = Arc::new(
        Encryption::from_master_key(Some("synthetic Telegram test master key only"), false)
            .unwrap(),
    );
    let state = AppState {
        pool: pool.clone(),
        encryption: Some(encryption.clone()),
        secure_cookies: false,
        shutdown: CancellationToken::new(),
    };
    let mut db = pool.begin().await.unwrap();
    let channels: String = sqlx::query_scalar(
        "SELECT value FROM public.params WHERE name='MESSENGER_ENABLED_CHANNELS' FOR UPDATE",
    )
    .fetch_one(&mut *db)
    .await
    .unwrap();
    sqlx::query("UPDATE public.params SET value=(value::jsonb||'[\"telegram\"]'::jsonb)::text WHERE name='MESSENGER_ENABLED_CHANNELS'")
        .execute(&mut *db).await.unwrap();
    let suffix = Uuid::new_v4().simple().to_string();
    let agent: i32 = sqlx::query_scalar(
        "WITH owner AS (INSERT INTO public.users(email,hashed_password,is_active) VALUES($1,'synthetic',true) RETURNING id),
              title AS (INSERT INTO public.titles(label,gender) VALUES('Synthetic','N') RETURNING id)
         INSERT INTO public.agents(code,user_id,title_id,first_name,last_name)
         SELECT $2,owner.id,title.id,'Synthetic','Telegram' FROM owner CROSS JOIN title RETURNING id",
    ).bind(format!("tg-{suffix}@example.test")).bind(format!("tg-{suffix}"))
        .fetch_one(&mut *db).await.unwrap();
    let service: i32 = sqlx::query_scalar(
        "INSERT INTO public.services(code,label,description,connection_schema,messenger_config)
         VALUES($1,'Synthetic Telegram','',
            '{\"params\":{\"bot_credential\":{\"type\":\"password\"}}}',
            '{\"service\":\"telegram\",\"param_map\":{\"token\":\"bot_credential\"}}') RETURNING id",
    ).bind(format!("tg-{suffix}")).fetch_one(&mut *db).await.unwrap();
    let connection: i32 = sqlx::query_scalar(
        "INSERT INTO public.connections(agent_id,service_id,active) VALUES($1,$2,true) RETURNING id",
    ).bind(agent).bind(service).fetch_one(&mut *db).await.unwrap();
    sqlx::query("INSERT INTO public.connection_params(connection_id,param_name,param_value) VALUES($1,'bot_credential',$2)")
        .bind(connection).bind(encryption.encrypt(TOKEN)).execute(&mut *db).await.unwrap();
    db.commit().await.unwrap();
    let (observed, mut events) = mpsc::unbounded_channel::<(bool, Option<i64>)>();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let origin = format!("http://{}/", listener.local_addr().unwrap());
    let router = Router::new()
        .fallback(post(remote))
        .with_state(Arc::new(Peer {
            events: observed,
            rotated_polls: AtomicUsize::new(0),
        }));
    let server = tokio::spawn(async move {
        axum::serve(listener, router).await.unwrap();
    });
    let mut leader = timeout(Duration::from_secs(5), elect(&state))
        .await
        .unwrap()
        .unwrap();
    let mut standby = PgConnection::connect_with(&pool.connect_options())
        .await
        .unwrap();
    assert!(!claim(&mut standby).await.unwrap());

    let mut listeners = Running::new();
    let scan = async |db: &mut PgConnection, listeners: &mut Running| {
        let mut accounts = discover(db).await.unwrap();
        accounts.retain(|id, _| *id == connection);
        reconcile(listeners, accounts, |scope| {
            tokio::spawn(
                crate::app::messenger::bridge_fixtures::polling_peer()
                    .scope(origin.clone(), receive(state.clone(), scope)),
            )
        })
        .await;
    };
    scan(&mut leader, &mut listeners).await;
    for offset in [None, Some(11)] {
        assert_eq!(
            timeout(Duration::from_secs(5), events.recv())
                .await
                .unwrap(),
            Some((false, offset))
        );
    }
    // A healthy long poll must not rewrite a healthy cursor or alter its
    // last-change timestamp. A later failed poll still increments the count.
    let scope = Scope { connection_id: connection, service_id: service, agent_id: agent, protocol: "telegram" };
    let before: chrono::DateTime<chrono::Utc> = sqlx::query_scalar(
        "SELECT updated_at FROM messenger_listener_state WHERE connection_id=$1",
    ).bind(connection).fetch_one(&mut leader).await.unwrap();
    record_poll_health(&mut leader, scope, true).await.unwrap();
    let after: chrono::DateTime<chrono::Utc> = sqlx::query_scalar(
        "SELECT updated_at FROM messenger_listener_state WHERE connection_id=$1",
    ).bind(connection).fetch_one(&mut leader).await.unwrap();
    assert_eq!(before, after);
    let original = listeners[&connection].task.as_ref().unwrap().id();
    scan(&mut leader, &mut listeners).await;
    assert_eq!(listeners[&connection].task.as_ref().unwrap().id(), original);
    sqlx::query("UPDATE connection_params SET param_value=$2 WHERE connection_id=$1 AND param_name='bot_credential'")
        .bind(connection).bind(encryption.encrypt(ROTATED)).execute(&pool).await.unwrap();
    scan(&mut leader, &mut listeners).await;
    assert_eq!(
        timeout(Duration::from_secs(5), events.recv())
            .await
            .unwrap(),
        Some((true, Some(11)))
    );
    timeout(Duration::from_secs(5), async {
        while !listeners[&connection].task.as_ref().unwrap().is_finished() {
            sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
    let failed: bool = sqlx::query_scalar(
        "SELECT NOT available AND reconnect_count=1 AND last_error IS NOT NULL
            AND protocol_cursors->>'telegram'='11' AND protocol_cursors->>'telegram_bot'='123456'
         FROM messenger_listener_state WHERE connection_id=$1",
    )
    .bind(connection)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert!(failed);
    let rows = sqlx::query_as::<_, (String, String)>(
        "SELECT remote_message_id,text FROM messenger_messages WHERE connection_id=$1",
    )
    .bind(connection)
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(
        rows,
        vec![("20:17".to_owned(), "Synthetic listener".to_owned())]
    );
    sqlx::query("UPDATE connections SET active=false WHERE id=$1")
        .bind(connection)
        .execute(&pool)
        .await
        .unwrap();
    scan(&mut leader, &mut listeners).await;
    assert!(listeners.is_empty());
    leader.close().await.unwrap();
    timeout(Duration::from_secs(3), async {
        while !claim(&mut standby).await.unwrap() {
            sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
    sqlx::query("UPDATE params SET value=$1 WHERE name='MESSENGER_ENABLED_CHANNELS'")
        .bind(channels)
        .execute(&pool)
        .await
        .unwrap();
    server.abort();
}
