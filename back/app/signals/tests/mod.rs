use super::*;
use crate::{app::realtime::POLICIES, core::{http::AppState, websocket}};
use tokio::time::timeout;
use tokio_util::sync::CancellationToken;

#[tokio::test]
async fn clock_coalesces_bursts_without_delaying_the_next_notice() {
    let signal = Signal::new();
    let mut clock = signal.clock(Duration::from_secs(30));
    for _ in 0..2 {
        signal.wake();
        signal.wake();
        tokio::select! {
            biased;
            _ = clock.tick() => {}
            _ = std::future::ready(()) => panic!("a pending notice must wake the consumer"),
        }
        assert!(!clock.changes.has_changed().unwrap());
    }
    clock.not_before(Instant::now() + Duration::from_secs(30));
    signal.wake();
    tokio::select! {
        biased;
        _ = clock.tick() => panic!("honor the consumer's explicit deadline"),
        _ = std::future::ready(()) => {}
    }
    assert!(clock.changes.has_changed().unwrap());
}

#[tokio::test]
#[ignore = "requires synchronized disposable PostgreSQL"]
async fn postgres_catalogues_observe_local_facts_and_transactional_peer_changes()
    -> Result<(), Box<dyn std::error::Error>>
{
    use crate::core::{events::{Fact, with_test_publisher}, store::{self, Store}};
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
    let engine = crate::app::dream::events::Engine::default();
    engine.refresh(&pool).await?;
    let id: i32 = sqlx::query_scalar("INSERT INTO roles(code) VALUES('role-first') RETURNING id")
        .fetch_one(&pool).await?;
    let read = || NAMES.get_or_try_init(&pool, id, || {
        sqlx::query_scalar("SELECT code FROM roles WHERE id=$1").bind(id).fetch_one(&pool)
    });

    // Exercise the post-commit hook without relying on listener timing.
    let Wakeup::Observer(_, connected) = store::wakeup() else { unreachable!() };
    connected(&pool, true);
    let first = read().await?;
    assert!(Arc::ptr_eq(&first, &read().await?));
    with_test_publisher(engine.clone(), Fact::RoleAssigned.commit(pool.begin().await?)).await?;
    assert!(Arc::ptr_eq(&first, &read().await?));
    let mut tx = pool.begin().await?;
    sqlx::query("UPDATE roles SET code='role-local' WHERE id=$1")
        .bind(id).execute(&mut *tx).await?;
    assert!(Arc::ptr_eq(&first, &read().await?));
    with_test_publisher(engine, Fact::RoleUpdated.commit(tx)).await?;
    assert_eq!(*read().await?, "role-local");
    connected(&pool, false);

    let shutdown = CancellationToken::new();
    let marker = Arc::new(tokio::sync::Notify::new());
    let (_router, _io) = websocket::attach_with_wakeups(
        axum::Router::new(),
        AppState { pool: pool.clone(), encryption: None, secure_cookies: false, shutdown: shutdown.clone() },
        "https://example.invalid", &POLICIES,
        vec![store::wakeup(), Wakeup::Notice("test.marker", marker.clone())],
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
        "https://example.invalid", &POLICIES,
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
    use crate::core::events::{Fact, with_test_publisher};
    let engine = crate::app::dream::events::Engine::default();
    engine.refresh(&pool).await?;
    let mut incoming = LISTENERS.clock(Duration::from_millis(100));
    let mut contacts = CONTACT.clock(Duration::from_millis(100));
    let mut outgoing = DIAL.clock(Duration::from_millis(100));
    tokio::join!(incoming.tick(), contacts.tick(), outgoing.tick());
    with_test_publisher(engine.clone(), Fact::ConnectionAutoAnswerChanged.commit(pool.begin().await?)).await?;
    timeout(Duration::from_secs(2), incoming.tick()).await?;
    assert!(timeout(Duration::from_millis(250), contacts.tick()).await.is_err());
    with_test_publisher(engine, Fact::SettingsUpdated.commit(pool.begin().await?)).await?;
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
    ONLINE.store(false, Ordering::Release);
    Ok(())
}
