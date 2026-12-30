use super::*;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use tokio::time::timeout;

#[tokio::test]
async fn runtime_progress_shutdown_interrupts_an_active_sample() {
    let pool = PgPoolOptions::new().connect_lazy_with(PgConnectOptions::new_without_pgpass());
    let stop = CancellationToken::new();
    let started = tokio::sync::Notify::new();
    let worker = periodic(pool, stop.clone(), Duration::from_secs(10), async |_| {
        started.notify_one();
        std::future::pending::<()>().await;
    });
    let cancel = async {
        started.notified().await;
        stop.cancel();
    };
    timeout(Duration::from_secs(2), async {
        tokio::join!(worker, cancel);
    })
    .await
    .expect("shutdown must not wait for a stalled sample");
}

#[tokio::test]
async fn runtime_progress_does_not_open_a_connection_after_shutdown() {
    let pool = PgPoolOptions::new()
        .max_connections(3)
        .connect_lazy_with(PgConnectOptions::new_without_pgpass());
    assert_eq!(pool_pressure(&pool), (0, 3));
    let stop = CancellationToken::new();
    stop.cancel();
    timeout(Duration::from_secs(1), serve(pool.clone(), stop))
        .await
        .unwrap();
    assert_eq!(pool.size(), 0);
    #[cfg(target_os = "linux")]
    assert!(temporary_free_bytes().is_some());
}

#[tokio::test]
#[ignore = "requires synchronized disposable PostgreSQL"]
async fn postgres_runtime_progress_separates_queue_age_unobserved_runs_and_uncertain_deliveries() {
    let pool = PgPoolOptions::new()
        .max_connections(1)
        .connect(&std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL").unwrap())
        .await
        .unwrap();
    let mut tx = pool.begin().await.unwrap();
    assert_eq!(
        sqlx::query_scalar::<_, String>("SELECT current_database()")
            .fetch_one(&mut *tx)
            .await
            .unwrap(),
        "rust_test"
    );
    // Sampling a full pool must not queue for a connection behind its sole borrower.
    assert_eq!(pool_pressure(&pool), (1, 1));
    timeout(Duration::from_secs(2), sample(&pool))
        .await
        .unwrap();
    // Check actual column names and types against DbAdmin's current schema.
    for query in [PROGRESS, PROCESS, WORK, NOTIFICATION] {
        sqlx::query(sqlx::AssertSqlSafe(format!("EXPLAIN {query}")))
            .execute(&mut *tx)
            .await
            .unwrap();
    }
    // Only session-local synthetic rows enter these assertions, regardless
    // of other test workers adding runs to the same synchronized schema.
    sqlx::raw_sql(include_str!("fixture.sql"))
        .execute(&mut *tx)
        .await
        .unwrap();
    let processes = sqlx::query_as::<_, Process>(sqlx::AssertSqlSafe(PROCESS.replace("public.", "pg_temp.")))
        .fetch_all(&mut *tx)
        .await
        .unwrap();
    assert_eq!(
        processes,
        vec![
            Process {
                engine: "galaris".into(),
                pending: 1,
                oldest_pending: 40.0,
                uncertain: 1,
                oldest_observation: 100.0
            },
            Process {
                engine: "n8n".into(),
                pending: 0,
                oldest_pending: 0.0,
                uncertain: 0,
                oldest_observation: 60.0
            },
        ]
    );
    let work = sqlx::query_as::<_, Work>(sqlx::AssertSqlSafe(WORK.replace("public.", "pg_temp.")))
        .fetch_one(&mut *tx)
        .await
        .unwrap();
    assert_eq!(
        work,
        Work {
            oldest_ready: 30.0,
            expired: 1
        }
    );
    let notifications =
        sqlx::query_as::<_, Notification>(sqlx::AssertSqlSafe(NOTIFICATION.replace("public.", "pg_temp.")))
            .fetch_all(&mut *tx)
            .await
            .unwrap();
    assert_eq!(
        notifications,
        vec![
            Notification {
                kind: "process".into(),
                oldest: 24.0,
                uncertain: 0
            },
            Notification {
                kind: "work".into(),
                oldest: 80.0,
                uncertain: 1
            },
        ]
    );
    let sample = sqlx::query_as::<_, Progress>(sqlx::AssertSqlSafe(PROGRESS.replace("public.", "pg_temp.")))
        .fetch_one(&mut *tx)
        .await
        .unwrap();
    assert_eq!(sample.work, work);
    assert_eq!(sample.processes, processes);
    assert_eq!(sample.notifications, notifications);
    tx.rollback().await.unwrap();
}

#[tokio::test]
#[ignore = "requires synchronized disposable PostgreSQL"]
async fn postgres_database_storage_reports_only_physical_relations_and_nonnegative_estimates() {
    let pool = PgPool::connect(&std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL").unwrap())
        .await
        .unwrap();
    let mut tx = pool.begin().await.unwrap();
    assert_eq!(
        sqlx::query_scalar::<_, String>("SELECT current_database()")
            .fetch_one(&mut *tx)
            .await
            .unwrap(),
        "rust_test"
    );
    sqlx::raw_sql(
        "CREATE TEMP TABLE synthetic_measurement AS SELECT generate_series(1,3) AS n;
        CREATE TEMP TABLE synthetic_empty(n integer);
        CREATE INDEX synthetic_index ON synthetic_measurement(n);
        CREATE TEMP VIEW synthetic_view AS SELECT * FROM synthetic_measurement;
        ANALYZE synthetic_measurement;",
    )
    .execute(&mut *tx)
    .await
    .unwrap();
    let query = STORAGE.replace("n.nspname='public'", "n.oid=pg_my_temp_schema()");
    let rows = sqlx::query_as::<_, Storage>(sqlx::AssertSqlSafe(query.as_str()))
        .fetch_all(&mut *tx)
        .await
        .unwrap();
    assert_eq!(rows.len(), 2);
    let sample = rows
        .iter()
        .find(|r| r.relation == "synthetic_measurement")
        .unwrap();
    assert_eq!(sample.estimated_rows, 3);
    assert!(sample.bytes.unwrap() > 0);
    assert_eq!(
        rows.iter()
            .find(|r| r.relation == "synthetic_empty")
            .unwrap()
            .estimated_rows,
        0
    );
    tx.rollback().await.unwrap();
}
