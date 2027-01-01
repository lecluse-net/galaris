use crate::{WEBSOCKET_POLICIES, app::signals::*, core::{http::AppState, websocket::{self, Wakeup}}};
use std::time::Duration;
use tokio::time::timeout;
use tokio_util::sync::CancellationToken;

/// Isolated PostgreSQL scenarios run their HTTP handlers on other tasks.
/// Start the production LISTEN loop before exercising a Work journey. A
/// socket client is unnecessary. The AppState shutdown token owns the loop.
pub(crate) async fn test_work_listener(state: crate::core::http::AppState) {
    use crate::{
        app::{inference, work},
        WEBSOCKET_POLICIES,
        core::websocket,
    };
    let ready = std::sync::Arc::new(tokio::sync::Notify::new());
    let (_router, _io) = websocket::attach_with_wakeups(
        axum::Router::new(),
        state,
        "https://example.invalid",
        &WEBSOCKET_POLICIES,
        vec![
            inference::worker::capacity_wakeup(),
            inference::store::result_wakeup(),
            work::control_wakeup(),
            wakeup(),
            Wakeup::Notice("test.ready", ready.clone()),
        ],
    );
    tokio::time::timeout(Duration::from_secs(5), ready.notified())
        .await
        .expect("PostgreSQL listener did not start");
    assert!(online());
}

/// Enable catalogue caching for the isolated test pool.
pub(crate) async fn test_catalogues(pool: &sqlx::PgPool) {
    let Wakeup::Observer(_, connected) = crate::core::websocket::store_wakeup() else {
        unreachable!()
    };
    connected(pool, true);
}

#[tokio::test]
#[ignore = "requires synchronized disposable PostgreSQL"]
async fn postgres_catalogues_observe_local_facts_and_transactional_peer_changes()
    -> Result<(), Box<dyn std::error::Error>>
{
    use crate::core::store::{self, Invalidation, Store};
    use std::sync::Arc;
    static NAMES: Store<i32, String> = Store::new(&["roles"], 2, 128, |_, name| {
        size_of::<i32>() + size_of::<String>() + name.capacity()
    });
    let url = std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL")?;
    let client = format!("catalogue-test-{}", uuid::Uuid::new_v4());
    let pool = sqlx::PgPool::connect_with(
        url.parse::<sqlx::postgres::PgConnectOptions>()?.application_name(&client),
    ).await?;
    let peer = sqlx::PgPool::connect(&url).await?;
    assert_eq!(sqlx::query_scalar::<_, String>("SELECT current_database()")
        .fetch_one(&pool).await?, "rust_test");
    let id: i32 = sqlx::query_scalar("INSERT INTO roles(code) VALUES('role-first') RETURNING id")
        .fetch_one(&pool).await?;
    let read = || NAMES.get_or_try_init(&pool, id, || {
        sqlx::query_scalar("SELECT code FROM roles WHERE id=$1").bind(id).fetch_one(&pool)
    });

    // Exercise the post-commit hook without relying on listener timing.
    let Wakeup::Observer(_, connected) = crate::core::websocket::store_wakeup() else { unreachable!() };
    connected(&pool, true);
    let first = read().await?;
    assert!(Arc::ptr_eq(&first, &read().await?));
    pool.begin().await?.commit().await?;
    assert!(Arc::ptr_eq(&first, &read().await?));
    let mut tx = pool.begin().await?;
    sqlx::query("UPDATE roles SET code='role-local' WHERE id=$1")
        .bind(id).execute(&mut *tx).await?;
    assert!(Arc::ptr_eq(&first, &read().await?));
    Invalidation::tables(&["roles"]).commit(tx).await?;
    assert_eq!(*read().await?, "role-local");
    connected(&pool, false);

    let shutdown = CancellationToken::new();
    let marker = Arc::new(tokio::sync::Notify::new());
    let (_router, _io) = websocket::attach_with_wakeups(
        axum::Router::new(),
        AppState { pool: pool.clone(), encryption: None, secure_cookies: false, shutdown: shutdown.clone() },
        "https://example.invalid", &WEBSOCKET_POLICIES,
        vec![crate::core::websocket::store_wakeup(), Wakeup::Notice("test.marker", marker.clone())],
    );
    timeout(Duration::from_secs(5), marker.notified()).await?;
    let local = read().await?;
    let mut tx = peer.begin().await?;
    store::stage(&mut tx, &["roles"]).await?;
    tx.rollback().await?;
    let mut tx = peer.begin().await?;
    store::stage(&mut tx, &["services"]).await?;
    websocket::notify(&mut tx, "test.marker", None, serde_json::Value::Null).await?;
    tx.commit().await?;
    timeout(Duration::from_secs(5), marker.notified()).await?;
    assert!(Arc::ptr_eq(&local, &read().await?));

    let mut tx = peer.begin().await?;
    sqlx::query("UPDATE roles SET code='role-peer' WHERE id=$1")
        .bind(id).execute(&mut *tx).await?;
    store::stage(&mut tx, &["roles"]).await?;
    websocket::notify(&mut tx, "test.marker", None, serde_json::Value::Null).await?;
    tx.commit().await?;
    timeout(Duration::from_secs(5), marker.notified()).await?;
    assert_eq!(*read().await?, "role-peer");

    // Simulate a missed invalidation, then interrupt only this test's LISTEN.
    // The next subscription must discard the warmed value and resume caching.
    sqlx::query("UPDATE roles SET code='role-missed' WHERE id=$1")
        .bind(id).execute(&peer).await?;
    assert_eq!(*read().await?, "role-peer");
    let listener: i32 = sqlx::query_scalar(
        "SELECT pid FROM pg_stat_activity WHERE datname=current_database()
         AND application_name=$1 AND query LIKE 'LISTEN %galaris_realtime%'",
    ).bind(&client).fetch_one(&peer).await?;
    assert!(sqlx::query_scalar::<_, bool>("SELECT pg_terminate_backend($1)")
        .bind(listener).fetch_one(&peer).await?);
    timeout(Duration::from_secs(8), marker.notified()).await?;
    let recovered = read().await?;
    assert_eq!(*recovered, "role-missed");
    assert!(Arc::ptr_eq(&recovered, &read().await?));

    let mut tx = peer.begin().await?;
    sqlx::query("UPDATE roles SET code='role-recovered' WHERE id=$1")
        .bind(id).execute(&mut *tx).await?;
    store::stage(&mut tx, &["roles"]).await?;
    websocket::notify(&mut tx, "test.marker", None, serde_json::Value::Null).await?;
    tx.commit().await?;
    timeout(Duration::from_secs(5), marker.notified()).await?;
    assert_eq!(*read().await?, "role-recovered");
    shutdown.cancel();
    Ok(())
}

#[tokio::test]
#[ignore = "requires synchronized disposable PostgreSQL"]
async fn postgres_queue_commits_wake_all_consumers_and_rollback_stays_idle()
    -> Result<(), Box<dyn std::error::Error>> {
    let pool = sqlx::PgPool::connect(&std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL")?).await?;
    assert_eq!(sqlx::query_scalar::<_, String>("SELECT current_database()")
        .fetch_one(&pool).await?, "rust_test");
    let shutdown = CancellationToken::new();
    let ready = std::sync::Arc::new(tokio::sync::Notify::new());
    let (_router, _io) = websocket::attach_with_wakeups(
        axum::Router::new(),
        AppState { pool: pool.clone(), encryption: None, secure_cookies: false, shutdown: shutdown.clone() },
        "https://example.invalid", &WEBSOCKET_POLICIES,
        vec![wakeup(), Wakeup::Notice("test.ready", ready.clone())],
    );
    timeout(Duration::from_secs(5), ready.notified()).await?;
    let mut first = SUBMISSION.clock(Duration::from_millis(100));
    let mut second = SUBMISSION.clock(Duration::from_millis(100));
    let mut unrelated = HUMAN.clock(Duration::from_millis(100));
    tokio::join!(first.tick(), second.tick(), unrelated.tick());
    let event = serde_json::json!({"id":uuid::Uuid::new_v4()});
    let mut tx = pool.begin().await?;
    websocket::notify(&mut tx, "task.create", None, event.clone()).await?;
    tx.rollback().await?;
    assert!(timeout(Duration::from_millis(350), first.tick()).await.is_err());
    for notice in ["task.create", "task.wake"] {
        let mut tx = pool.begin().await?;
        websocket::notify(&mut tx, notice, None, event.clone()).await?;
        tx.commit().await?;
        timeout(Duration::from_secs(2), async { tokio::join!(first.tick(), second.tick()); }).await?;
    }
    assert!(timeout(Duration::from_millis(250), unrelated.tick()).await.is_err());
    unrelated.after(Duration::from_millis(50));
    timeout(Duration::from_millis(500), unrelated.tick()).await?;
    // A configuration commit reaches both elected supervisors. It must
    // not dispatch calls or process pending contact data on its own.
    use crate::core::store::Invalidation;
    let mut incoming = LISTENERS.clock(Duration::from_millis(100));
    let mut contacts = CONTACT.clock(Duration::from_millis(100));
    let mut outgoing = DIAL.clock(Duration::from_millis(100));
    tokio::join!(incoming.tick(), contacts.tick(), outgoing.tick());
    Invalidation::listeners(&["connections", "connection_params"]).commit(pool.begin().await?).await?;
    timeout(Duration::from_secs(2), incoming.tick()).await?;
    assert!(timeout(Duration::from_millis(250), contacts.tick()).await.is_err());
    Invalidation::settings().commit(pool.begin().await?).await?;
    timeout(Duration::from_secs(2), async { tokio::join!(incoming.tick(), contacts.tick()); }).await?;
    assert!(timeout(Duration::from_millis(250), outgoing.tick()).await.is_err());
    let mut source = MEMORY_SOURCE.clock(Duration::from_secs(5));
    let mut index = MEMORY_INDEX.clock(Duration::from_secs(5));
    tokio::join!(source.tick(), index.tick());
    let id = uuid::Uuid::new_v4();
    let mut tx = pool.begin().await?;
    crate::app::memory::stage_goal_projections(&mut tx, &[id]).await?;
    tx.commit().await?;
    timeout(Duration::from_secs(2), source.tick()).await?;
    assert!(timeout(Duration::from_millis(250), index.tick()).await.is_err());
    let mut tx = pool.begin().await?;
    crate::app::memory::stage_index(&mut tx, id, "synthetic").await?;
    tx.commit().await?;
    timeout(Duration::from_secs(2), index.tick()).await?;
    let mut tx = pool.begin().await?;
    crate::core::store::stage(&mut tx, &["agents", "llm_profiles"]).await?;
    tx.commit().await?;
    timeout(Duration::from_secs(2), async { tokio::join!(incoming.tick(), index.tick()); }).await?;
    assert!(timeout(Duration::from_millis(250), source.tick()).await.is_err());
    shutdown.cancel();
    let Wakeup::Observer(_, connected) = wakeup() else { unreachable!() };
    connected(&pool, false);
    Ok(())
}
