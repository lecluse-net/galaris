use super::*;
use crate::core::{http::AppState, websocket};
use tokio::time::timeout;

#[tokio::test]
#[ignore = "requires synchronized disposable PostgreSQL"]
async fn postgres_lab_idle_scan_wakes_only_for_its_committed_queue()
-> Result<(), Box<dyn std::error::Error>> {
    let pool =
        sqlx::PgPool::connect(&std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL")?).await?;
    assert_eq!(
        sqlx::query_scalar::<_, String>("SELECT current_database()").fetch_one(&pool).await?,
        "rust_test"
    );
    let shutdown = CancellationToken::new();
    let mut wakeups = vec![];
    let evaluations = Schedule::register(&mut wakeups, EVALUATIONS);
    let campaigns = Schedule::register(&mut wakeups, CAMPAIGNS);
    let state = AppState {
        pool: pool.clone(),
        encryption: None,
        secure_cookies: false,
        shutdown: shutdown.clone(),
    };
    let (_router, _io) = websocket::attach_with_wakeups(
        axum::Router::new(),
        state,
        "https://example.invalid",
        &crate::app::realtime::POLICIES,
        wakeups,
    );
    // LISTEN acknowledges each queue before the first transaction.
    timeout(Duration::from_secs(5), evaluations.0.notified()).await?;
    timeout(Duration::from_secs(5), campaigns.0.notified()).await?;
    let (sent, mut scans) = tokio::sync::mpsc::unbounded_channel();
    let worker = tokio::spawn(evaluations.run(shutdown.clone(), async move || {
        sent.send(Instant::now()).unwrap();
        false
    }));
    let mut next = async || timeout(Duration::from_secs(5), scans.recv()).await.unwrap().unwrap();
    let start = next().await;
    next().await;
    let second = next().await;
    assert!(second - start >= Duration::from_millis(2900));

    let mut tx = pool.begin().await?;
    websocket::notify(&mut tx, EVALUATIONS, None, serde_json::Value::Null).await?;
    tx.rollback().await?;
    let mut db = pool.acquire().await?;
    websocket::notify(&mut db, CAMPAIGNS, None, serde_json::Value::Null).await?;
    timeout(Duration::from_secs(2), campaigns.0.notified()).await?;
    let committed = Instant::now();
    websocket::notify(&mut db, EVALUATIONS, None, serde_json::Value::Null).await?;
    let woken = timeout(Duration::from_secs(2), next()).await?;
    assert!(woken >= committed);
    // If a later hint is lost, the short recovery timer must be armed again.
    timeout(Duration::from_secs(2), next()).await?;
    shutdown.cancel();
    timeout(Duration::from_secs(1), worker).await??;
    Ok(())
}
