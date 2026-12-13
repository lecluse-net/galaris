use std::{fs, path::PathBuf};

use serde_json::json;
use sqlx::PgPool;

use super::*;
use crate::{
    app::memory::{LegacyCleanup, process_legacy_cleanup, projection::digest},
    core::{database, settings::Settings},
};

const ROUNDTRIP_REF: &str = "08234090-8c31-47bc-93b0-e7f4860dc9da";
const PYTHON_JOB: &str = "00ff4d00-8c31-47bc-bed9-3e0551b6c980";
const PYTHON_REF: &str = "17683d2a-b112-47fe-b920-c7d8074a78fe";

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

#[tokio::test]
#[ignore = "run only through the isolated Python/Rust storage journal roundtrip"]
async fn postgres_cleanup_journal_python_roundtrip() -> Result<(), Box<dyn std::error::Error>> {
    let pool = pool()?;
    let root = PathBuf::from(std::env::var("HOME")?).join(".codex/tmp/assistant/memory");
    let resource = Uuid::parse_str(ROUNDTRIP_REF)?;
    let python_job = Uuid::parse_str(PYTHON_JOB)?;
    let shard = root.join(&ROUNDTRIP_REF[..2]);
    let content = shard.join(ROUNDTRIP_REF);
    let unrelated = shard.join("unrelated-fixture");
    let python_shard = root.join(&PYTHON_REF[..2]);
    let python_bytes = python_shard.join(PYTHON_REF);
    match std::env::var("GALARIS_TEST_MEMORY_JOURNAL_ROUNDTRIP")?.as_str() {
        "stage" => {
            let mut tx = pool.begin().await?;
            reconcile(&mut tx).await?;
            let compatible = Uuid::parse_str(PYTHON_REF)?;
            sqlx::query(
                "INSERT INTO public.memory_automation_jobs(id,kind,idempotency_key,payload)
                         VALUES($1,'resource_cleanup',$2,$3)",
            )
            .bind(python_job)
            .bind(digest(&format!("resource_cleanup:native:{compatible}")))
            .bind(json!({"provider_code":"native","resource_id":compatible}))
            .execute(&mut *tx)
            .await?;
            assert_eq!(enqueue(&mut tx, LEGACY, &[resource]).await?.len(), 1);
            fs::create_dir_all(&root)?;
            fs::create_dir(&shard)?;
            fs::create_dir(&python_shard)?;
            fs::write(&content, "Synthetic legacy Memory bytes")?;
            fs::write(&unrelated, "Unrelated bytes")?;
            fs::write(&python_bytes, "Synthetic compatible Python bytes")?;
            tx.commit().await?;
        }
        "resume" => {
            let (id, status, attempts): (Uuid, String, i32) = sqlx::query_as(
                "SELECT id,status,attempts FROM galaris_memory_runtime.storage_cleanup WHERE kind=$1 AND resource_ref=$2",
            ).bind(LEGACY).bind(resource).fetch_one(&pool).await?;
            assert_eq!((status.as_str(), attempts), ("pending", 0));
            assert_eq!(
                sqlx::query_scalar::<_, String>(
                    "SELECT status FROM public.memory_automation_jobs WHERE id=$1"
                )
                .bind(python_job)
                .fetch_one(&pool)
                .await?,
                "success"
            );
            assert_eq!(
                fs::read_to_string(&content)?,
                "Synthetic legacy Memory bytes"
            );
            assert!(!python_bytes.exists());
            assert_eq!(
                process_legacy_cleanup(&pool, &root, Some(id)).await?,
                LegacyCleanup::Removed
            );
            assert_eq!(
                process_legacy_cleanup(&pool, &root, Some(id)).await?,
                LegacyCleanup::Idle
            );
            assert!(!content.exists());
            assert_eq!(fs::read_to_string(unrelated)?, "Unrelated bytes");
            fs::remove_dir_all(shard)?;
            // Python may already have removed the empty directory along with its file.
            match fs::remove_dir(python_shard) {
                Ok(()) => {}
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(error) => return Err(error.into()),
            }
        }
        phase => return Err(format!("Unexpected synthetic journal test phase: {phase}").into()),
    }
    Ok(())
}
