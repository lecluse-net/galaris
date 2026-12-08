use sqlx::postgres::PgPoolOptions;
use tokio::time::{sleep, timeout};

use super::super::{search::SearchError, tests::Sources};
use super::*;
use crate::core::{database, settings::Settings};

type TestResult<T = ()> = Result<T, Box<dyn Error + Send + Sync>>;
const GUIDE: &str = "docs/fr/user/navigation.md";

#[derive(Clone, Copy)]
enum WriterOutcome {
    Commit,
    Rollback,
    SourcesChanged,
    StillLocked,
}

async fn wait_for_writer_lock(pool: &PgPool, application: &str, waiting: bool) -> TestResult {
    timeout(Duration::from_secs(4), async {
        loop {
            let locked: bool = sqlx::query_scalar(
                "SELECT EXISTS(SELECT FROM pg_stat_activity WHERE application_name=$1
                               AND wait_event_type='Lock' AND state='active')",
            )
            .bind(application)
            .fetch_one(pool)
            .await?;
            if locked == waiting {
                return Ok::<(), sqlx::Error>(());
            }
            sleep(Duration::from_millis(5)).await;
        }
    })
    .await??;
    Ok(())
}

async fn assert_current(pool: &PgPool, corpus: &Corpus) -> TestResult {
    let rows: Vec<String> = sqlx::query_scalar(
        "SELECT fingerprint FROM public.documentation_passages ORDER BY fingerprint",
    )
    .fetch_all(pool)
    .await?;
    let mut keys = corpus
        .passages
        .iter()
        .map(|passage| passage.fingerprint.clone())
        .collect::<Vec<_>>();
    keys.sort_unstable();
    assert_eq!(rows, keys);
    Ok(())
}

#[tokio::test]
#[ignore = "requires PostgreSQL 17/pgvector initialized by Rust DbAdmin"]
async fn postgres_documentation_refresh_retries_real_contention_and_rolls_back_changed_sources()
-> TestResult {
    let settings = Settings::from_env()?;
    assert_eq!(settings.app_env, "test");
    assert_eq!(settings.database.name, "rust_test");
    let pool = database::pool(&settings.database);
    let application = format!("documentation-refresh-{}", uuid::Uuid::new_v4().simple());
    let refresh_pool = PgPoolOptions::new()
        .max_connections(1)
        .after_connect({
            let application = application.clone();
            move |db, _| {
                let application = application.clone();
                Box::pin(async move {
                    sqlx::query("SELECT set_config('application_name',$1,false),set_config('lock_timeout','250ms',false)")
                        .bind(application)
                        .execute(db)
                        .await?;
                    Ok(())
                })
            }
        })
        .connect_with((*pool.connect_options()).clone())
        .await?;

    let sources = Sources::new();
    for outcome in [
        WriterOutcome::Commit,
        WriterOutcome::Rollback,
        WriterOutcome::SourcesChanged,
        WriterOutcome::StillLocked,
    ] {
        sources.release();
        let root = sources.0.clone();
        let original = load_async(Some(root.clone())).await?;
        refresh_with(&pool, None, Duration::from_secs(5), || {
            load_async(Some(root.clone()))
        })
        .await?;
        sources.write(
            GUIDE,
            "# Navigation nouvelle\n\nLes stations se trouvent après le tunnel du phare.",
        );
        let replacement = load_async(Some(root.clone())).await?;
        let expected = check_corpus(&replacement, None)?;

        let mut writer = pool.begin().await?;
        synchronize(&replacement, &mut writer).await?;
        let selected = refresh_pool.clone();
        let task = tokio::spawn(async move {
            let budget = if matches!(outcome, WriterOutcome::StillLocked) {
                2
            } else {
                6
            };
            refresh_with(
                &selected,
                Some(&expected),
                Duration::from_secs(budget),
                || load_async(Some(root.clone())),
            )
            .await
        });
        wait_for_writer_lock(&pool, &application, true).await?;
        // A real PostgreSQL lock timeout must end the blocked attempt before
        // the competing transaction is released, not merely wait for commit.
        wait_for_writer_lock(&pool, &application, false).await?;
        assert!(
            !task.is_finished(),
            "A retryable lock failure must start a fresh attempt"
        );

        match outcome {
            WriterOutcome::Commit => writer.commit().await?,
            WriterOutcome::Rollback => writer.rollback().await?,
            WriterOutcome::SourcesChanged => {
                sources.write(GUIDE, "# Navigation changée\n\nUne nouvelle édition est intervenue pendant le verrou.");
                writer.rollback().await?;
            }
            WriterOutcome::StillLocked => {
                let error = timeout(Duration::from_secs(3), task).await??.unwrap_err();
                assert!(error.to_string().contains("refresh exceeded 2 seconds"));
                writer.rollback().await?;
                assert_current(&pool, &original).await?;
                continue;
            }
        }
        let report = timeout(Duration::from_secs(6), task).await??;
        if matches!(outcome, WriterOutcome::SourcesChanged) {
            assert!(
                report
                    .unwrap_err()
                    .to_string()
                    .contains("differs from the prepared")
            );
            assert_current(&pool, &original).await?;
        } else {
            assert_eq!(report?.indexed_passages, replacement.passage_count());
            assert_current(&pool, &replacement).await?;
        }
    }

    let unrelated = sqlx::query("SELECT * FROM public.synthetic_missing_documentation_table")
        .fetch_all(&pool)
        .await
        .unwrap_err();
    assert_eq!(
        unrelated
            .as_database_error()
            .and_then(|error| error.code())
            .as_deref(),
        Some("42P01")
    );
    assert!(!retryable(&SearchError::Database(unrelated)));
    Ok(())
}
