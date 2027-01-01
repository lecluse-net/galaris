use super::*;
use crate::{
    WEBSOCKET_POLICIES,
    core::{http::AppState, websocket},
};
use futures_util::FutureExt;
use serde_json::json;
use tokio::time::timeout;
use tokio_util::sync::CancellationToken;

#[tokio::test]
async fn local_controls_coalesce_by_work_and_pool_and_retire_the_last_observer() {
    let pool = PgPool::connect_lazy("postgres://localhost/rust_test").unwrap();
    let other = PgPool::connect_lazy("postgres://localhost/rust_test").unwrap();
    let work = Uuid::new_v4();
    let event = json!({"id":work});
    let mut first = Control::subscribe(&pool, work);
    let mut second = Control::subscribe(&pool.clone(), work);
    let mut separate = Control::subscribe(&other, work);
    let mut unrelated = Control::subscribe(&pool, Uuid::new_v4());
    observe(&pool, Some(("task.update", &event)));
    observe(&pool, Some(("work.update", &event)));
    assert!(first.changed().now_or_never().is_some());
    assert!(first.changed().now_or_never().is_none());
    assert!(second.changed().now_or_never().is_some());
    assert!(unrelated.changed().now_or_never().is_none());
    assert!(separate.changed().now_or_never().is_none());
    drop(first);
    observe(&pool, None);
    assert!(second.changed().now_or_never().is_some());
    assert!(unrelated.changed().now_or_never().is_some());
    assert!(separate.changed().now_or_never().is_none());
    drop(second);
    drop(separate);
    assert!(!ACTIVE.lock().unwrap().iter().any(|slot| slot.work == work));
}

#[tokio::test]
#[ignore = "requires synchronized disposable PostgreSQL"]
async fn postgres_work_controls_follow_commits_without_browser_sessions()
-> Result<(), Box<dyn std::error::Error>> {
    let pool = PgPool::connect(&std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL")?).await?;
    assert_eq!(
        sqlx::query_scalar::<_, String>("SELECT current_database()")
            .fetch_one(&pool)
            .await?,
        "rust_test"
    );
    let shutdown = CancellationToken::new();
    let ready = Arc::new(tokio::sync::Notify::new());
    let (_router, _io) = websocket::attach_with_wakeups(
        axum::Router::new(),
        AppState {
            pool: pool.clone(),
            encryption: None,
            secure_cookies: false,
            shutdown: shutdown.clone(),
        },
        "https://example.invalid",
        &WEBSOCKET_POLICIES,
        vec![
            control_wakeup(),
            Wakeup::Notice("test.ready", ready.clone()),
        ],
    );
    timeout(Duration::from_secs(5), ready.notified()).await?;
    let work = Uuid::new_v4();
    let mut control = Control::subscribe(&pool, work);
    let event = json!({"id":work});
    let mut tx = pool.begin().await?;
    websocket::notify(&mut tx, "task.update", None, event.clone()).await?;
    tx.rollback().await?;
    // A later committed notice serves as a barrier without timing sleeps.
    let mut tx = pool.begin().await?;
    websocket::notify(&mut tx, "test.ready", None, Value::Null).await?;
    tx.commit().await?;
    timeout(Duration::from_secs(5), ready.notified()).await?;
    assert!(control.changed().now_or_never().is_none());
    let mut tx = pool.begin().await?;
    websocket::notify(&mut tx, "task.update", None, event).await?;
    tx.commit().await?;
    timeout(Duration::from_secs(5), control.changed()).await?;
    shutdown.cancel();
    Ok(())
}
