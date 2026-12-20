use std::{fs, path::PathBuf};

use serde_json::json;
use sqlx::PgPool;

use super::*;
use crate::{
    app::memory::{LegacyCleanup, process_legacy_cleanup, projection::digest},
    core::{database, settings::Settings},
};

fn pool() -> Result<PgPool, Box<dyn std::error::Error>> {
    let settings = Settings::from_env()?;
    assert_eq!(settings.app_env, "test");
    assert_eq!(settings.database.name, "rust_test");
    Ok(database::pool(&settings.database))
}

#[tokio::test]
#[ignore = "requires synchronized disposable PostgreSQL"]
async fn postgres_cleanup_journal_merges_only_proven_intents_and_bounds_claims()
-> Result<(), Box<dyn std::error::Error>> {
    let pool = pool()?;
    let mut tx = pool.begin().await?;
    let old = Uuid::new_v4();
    let valid_legacy = Uuid::new_v4();
    let valid_managed = Uuid::new_v4();
    let legacy_job = Uuid::new_v4();
    let managed_job = Uuid::new_v4();
    let mismatched = Uuid::new_v4();
    let python = Uuid::new_v4();
    for (job, kind, key, payload, status) in [
        (
            legacy_job,
            LEGACY,
            digest(&format!("{LEGACY}:native:{valid_legacy}")),
            json!({"provider_code":"native","resource_id":valid_legacy}),
            "pending",
        ),
        (
            managed_job,
            MANAGED,
            digest(&format!("{MANAGED}:{valid_managed}")),
            json!({"file_id":valid_managed}),
            "running",
        ),
        (
            mismatched,
            LEGACY,
            digest(&format!("{LEGACY}:native:{old}")),
            json!({"provider_code":"native","resource_id":Uuid::new_v4()}),
            "pending",
        ),
        (
            python,
            "resource_cleanup",
            digest(&format!("resource_cleanup:native:{old}")),
            json!({"provider_code":"native","resource_id":old}),
            "pending",
        ),
    ] {
        sqlx::query("INSERT INTO public.memory_automation_jobs(id,kind,idempotency_key,payload,status,attempts,available_at)
                     VALUES($1,$2,$3,$4,$5,2,statement_timestamp()-interval '30 seconds')")
            .bind(job).bind(kind).bind(key).bind(payload).bind(status).execute(&mut *tx).await?;
    }
    reconcile(&mut tx).await?;
    reconcile(&mut tx).await?;
    let remaining: Vec<Uuid> =
        sqlx::query_scalar("SELECT id FROM public.memory_automation_jobs WHERE id=ANY($1)")
            .bind(&[legacy_job, managed_job, mismatched, python][..])
            .fetch_all(&mut *tx)
            .await?;
    assert_eq!(remaining.len(), 2);
    assert!(remaining.contains(&python) && remaining.contains(&mismatched));
    let rows: Vec<(Uuid, Uuid, i32, bool)> = sqlx::query_as(
        "SELECT id,resource_ref,attempts,status='pending' AND available_at<statement_timestamp()
         FROM galaris_memory_runtime.storage_cleanup WHERE id=ANY($1) ORDER BY kind",
    )
    .bind(&[legacy_job, managed_job][..])
    .fetch_all(&mut *tx)
    .await?;
    assert_eq!(
        rows,
        [
            (legacy_job, valid_legacy, 2, true),
            (managed_job, valid_managed, 2, true)
        ]
    );
    assert_eq!(next_delay(&mut *tx).await?, Some(std::time::Duration::ZERO));
    let first = claim(&mut *tx, MANAGED, Some(managed_job)).await?.unwrap();
    assert!(claim(&mut *tx, MANAGED, Some(managed_job)).await?.is_none());
    sqlx::query("UPDATE galaris_memory_runtime.storage_cleanup SET attempts=7,locked_at=now()-interval '6 minutes' WHERE id=$1")
        .bind(managed_job).execute(&mut *tx).await?;
    let final_claim = claim(&mut *tx, MANAGED, Some(managed_job)).await?.unwrap();
    acknowledge(&mut *tx, first, "removed", None).await?;
    assert!(claim(&mut *tx, MANAGED, Some(managed_job)).await?.is_none());
    acknowledge(
        &mut *tx,
        final_claim,
        "deferred",
        Some("Synthetic unavailable store"),
    )
    .await?;
    let evidence: (String, i32, String, String) = sqlx::query_as(
        "SELECT status,attempts,outcome,last_error FROM galaris_memory_runtime.storage_cleanup WHERE id=$1",
    ).bind(managed_job).fetch_one(&mut *tx).await?;
    assert_eq!(
        evidence,
        (
            "abandoned".into(),
            8,
            "abandoned".into(),
            "Synthetic unavailable store".into()
        )
    );
    assert!(claim(&mut *tx, MANAGED, Some(managed_job)).await?.is_none());
    tx.rollback().await?;
    Ok(())
}

struct LegacyStore(PathBuf);

impl Drop for LegacyStore {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[tokio::test]
#[ignore = "requires synchronized disposable PostgreSQL and a synthetic legacy store"]
async fn postgres_cleanup_journal_resumes_committed_intents_without_replaying_historical_jobs()
-> Result<(), Box<dyn std::error::Error>> {
    let resource = Uuid::new_v4();
    let historical = Uuid::new_v4();
    let historical_job = Uuid::new_v4();
    let root = std::env::temp_dir().join(format!("memory-journal-{resource}"));
    fs::create_dir(&root)?;
    let store = LegacyStore(root);
    let shard = store.0.join(&resource.to_string()[..2]);
    fs::create_dir(&shard)?;
    let content = shard.join(resource.to_string());
    let unrelated = shard.join("unrelated-fixture");
    fs::write(&content, "Synthetic legacy Memory bytes")?;
    fs::write(&unrelated, "Unrelated bytes")?;

    // A previous installation already completed the generic cleanup. A newer
    // native intent is committed, but its worker has not run before restart.
    let previous = pool()?;
    let mut tx = previous.begin().await?;
    let payload = json!({"provider_code":"native","resource_id":historical});
    sqlx::query(
        "INSERT INTO public.memory_automation_jobs(id,kind,idempotency_key,payload,status,attempts)
         VALUES($1,'resource_cleanup',$2,$3,'success',1)",
    )
    .bind(historical_job)
    .bind(digest(&format!("resource_cleanup:native:{historical}")))
    .bind(&payload)
    .execute(&mut *tx)
    .await?;
    let jobs = enqueue(&mut tx, LEGACY, &[resource]).await?;
    assert_eq!(jobs.len(), 1);
    let job = jobs[0];
    tx.commit().await?;
    previous.close().await;

    let current = pool()?;
    let mut tx = current.begin().await?;
    reconcile(&mut tx).await?;
    tx.commit().await?;
    let pending: (Uuid, String, i32) = sqlx::query_as(
        "SELECT id,status,attempts FROM galaris_memory_runtime.storage_cleanup
         WHERE kind=$1 AND resource_ref=$2",
    )
    .bind(LEGACY)
    .bind(resource)
    .fetch_one(&current)
    .await?;
    assert_eq!(pending, (job, "pending".into(), 0));
    assert_eq!(
        fs::read_to_string(&content)?,
        "Synthetic legacy Memory bytes"
    );
    assert_eq!(
        process_legacy_cleanup(&current, &store.0, Some(job)).await?,
        LegacyCleanup::Removed
    );
    let mut tx = current.begin().await?;
    reconcile(&mut tx).await?;
    assert!(enqueue(&mut tx, LEGACY, &[resource]).await?.is_empty());
    tx.commit().await?;
    assert_eq!(
        process_legacy_cleanup(&current, &store.0, Some(job)).await?,
        LegacyCleanup::Idle
    );
    assert!(!content.try_exists()?);
    assert_eq!(fs::read_to_string(&unrelated)?, "Unrelated bytes");
    let receipt: (String, String, i32) = sqlx::query_as(
        "SELECT status,outcome,attempts FROM galaris_memory_runtime.storage_cleanup WHERE id=$1",
    )
    .bind(job)
    .fetch_one(&current)
    .await?;
    assert_eq!(receipt, ("success".into(), "removed".into(), 1));
    let original: (String, i32, serde_json::Value) = sqlx::query_as(
        "SELECT status,attempts,payload FROM public.memory_automation_jobs WHERE id=$1",
    )
    .bind(historical_job)
    .fetch_one(&current)
    .await?;
    assert_eq!(original, ("success".into(), 1, payload));
    assert!(
        !sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS(SELECT FROM galaris_memory_runtime.storage_cleanup WHERE resource_ref=$1)",
        )
        .bind(historical)
        .fetch_one(&current)
        .await?
    );
    sqlx::query("DELETE FROM public.memory_automation_jobs WHERE id=$1")
        .bind(historical_job)
        .execute(&current)
        .await?;
    sqlx::query("DELETE FROM galaris_memory_runtime.storage_cleanup WHERE id=$1")
        .bind(job)
        .execute(&current)
        .await?;
    Ok(())
}
