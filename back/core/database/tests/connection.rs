use sqlx::{Connection, Executor, PgConnection};
use std::{error::Error, time::Duration};

#[tokio::test]
#[ignore = "requires disposable PostgreSQL"]
async fn postgres_pool_isolates_interrupted_requests() -> Result<(), Box<dyn Error>> {
    let mut settings = crate::core::settings::Settings::from_env()?.database;
    assert_eq!(settings.name, "rust_test");
    settings.max_connections = 1;
    let mut observer =
        PgConnection::connect(&std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL")?).await?;

    for pre_ping in [true, false] {
        settings.pre_ping = pre_ping;
        let pool = super::pool(&settings);
        let pid: i32 = sqlx::query_scalar("SELECT pg_backend_pid()")
            .fetch_one(&pool)
            .await?;
        let mut ordinary = pool.begin().await?;
        ordinary.execute("SELECT 1").await?;
        drop(ordinary);
        let mut session = pool.acquire().await?;
        assert_eq!(
            pid,
            sqlx::query_scalar::<_, i32>("SELECT pg_backend_pid()")
                .fetch_one(&mut *session)
                .await?
        );

        // Hold the server between accepting BEGIN and the driver's confirmation.
        let mut lock = observer.begin().await?;
        sqlx::query("SELECT pg_advisory_xact_lock($1)")
            .bind(i64::from(pid))
            .execute(&mut *lock)
            .await?;
        {
            let mut begin = session.begin_with(sqlx::AssertSqlSafe(format!(
                "BEGIN; SELECT set_config('probe.request', 'previous', true); SELECT pg_advisory_xact_lock({pid})"
            )));
            tokio::select! {
                _ = &mut begin => panic!("the transaction should still be blocked"),
                result = tokio::time::timeout(Duration::from_secs(5), async {
                    while !sqlx::query_scalar::<_, bool>(
                        "SELECT pg_backend_pid()=ANY(pg_blocking_pids($1))",
                    ).bind(pid).fetch_one(&mut *lock).await? {
                        tokio::task::yield_now().await;
                    }
                    Ok::<_, sqlx::Error>(())
                }) => result??,
            }
        }
        drop(session);
        lock.rollback().await?;
        let fresh: bool = sqlx::query_scalar(
            "SELECT current_setting('probe.request', true) IS DISTINCT FROM 'previous'",
        )
        .fetch_one(&pool)
        .await?;
        assert!(
            fresh,
            "cancelled BEGIN leaked its transaction (pre_ping={pre_ping})"
        );

        // A failed BEGIN can also leave PostgreSQL in an aborted transaction.
        let error = pool.begin_with("BEGIN; SELECT 1/0").await.unwrap_err();
        assert_eq!(
            error.as_database_error().and_then(|e| e.code()).as_deref(),
            Some("22012")
        );
        let mut next = pool
            .begin_with("BEGIN ISOLATION LEVEL REPEATABLE READ")
            .await?;
        next.execute("SELECT 1").await?;
        next.commit().await?;
        pool.close().await;
    }
    Ok(())
}
