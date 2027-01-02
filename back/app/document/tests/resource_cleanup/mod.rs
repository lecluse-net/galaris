use super::*;
use crate::app::document::agent_library::tests::{document, user};
use serde_json::json;
use sha2::{Digest, Sha256};
use std::{fs, path::PathBuf};

struct Scratch(PathBuf);
impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

async fn enqueue(pool: &PgPool, document: Uuid, pointer: Uuid) -> Result<Uuid, sqlx::Error> {
    sqlx::query_scalar(
        "INSERT INTO public.document_automation_jobs(id,kind,idempotency_key,payload)
        VALUES(gen_random_uuid(),'resource_cleanup',$1,$2) RETURNING id",
    )
    .bind(hex::encode(Sha256::digest(format!(
        "document_cleanup:native:{pointer}:{document}"
    ))))
    .bind(json!({"provider":"native","pointer":pointer}))
    .fetch_one(pool)
    .await
}

async fn drain(pool: &PgPool, roots: &CleanupRoots, id: Uuid) -> Result<(), sqlx::Error> {
    for _ in 0..50 {
        assert!(process_next(pool, roots, Some(id)).await?);
        let status: String = sqlx::query_scalar(
            "UPDATE public.document_automation_jobs SET available_at=now() WHERE id=$1 RETURNING status"
        ).bind(id).fetch_one(pool).await?;
        if status == "success" {
            assert!(!process_next(pool, roots, Some(id)).await?);
            return Ok(());
        }
        assert_eq!(status, "pending");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    panic!("Document cleanup repeatedly deferred")
}

#[tokio::test]
#[ignore = "requires synchronized disposable PostgreSQL and scratch storage"]
async fn postgres_document_resource_cleanup_preserves_live_references_and_replays_both_stores()
-> Result<(), Box<dyn std::error::Error>> {
    let pool = PgPool::connect(&std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL")?).await?;
    assert_eq!(
        sqlx::query_scalar::<_, String>("SELECT current_database()")
            .fetch_one(&pool)
            .await?,
        "rust_test"
    );
    let scratch =
        Scratch(std::env::temp_dir().join(format!("document-cleanup-{}", Uuid::new_v4())));
    let mut roots = CleanupRoots {
        legacy: scratch.0.join("legacy"),
        managed: scratch.0.join("managed"),
        legacy_binding: None,
    };
    fs::create_dir_all(&roots.legacy)?;
    fs::create_dir_all(&roots.managed)?;
    roots.legacy_binding =
        Some(storage::bind_writable_legacy_root(&roots.legacy, None, &[]).unwrap());
    let mut tx = pool.begin().await?;
    for reconciler in crate::app::document::memory_port::MODULE.reconcilers {
        (reconciler.apply)(&mut tx).await?;
    }
    let store: Uuid = sqlx::query_scalar(
        "INSERT INTO public.file_stores(id,code) VALUES(gen_random_uuid(),'disk')
        ON CONFLICT(code) DO UPDATE SET code=excluded.code RETURNING id",
    )
    .fetch_one(&mut *tx)
    .await?;
    fs::write(roots.managed.join(".store-uuid"), store.to_string())?;
    let (owner, _) = user(&mut tx, &["DOCUMENT_EDIT"]).await;
    let (doc, _) = document(&mut tx, Some(owner), None, "text", &[]).await;
    let (live, _) = document(&mut tx, Some(owner), None, "text", &[]).await;
    let file = Uuid::new_v4();
    let bytes = b"Synthetic content";
    let key = storage::file_key(file);
    let managed = roots.managed.join(&key);
    fs::create_dir_all(managed.parent().unwrap())?;
    fs::write(&managed, bytes)?;
    sqlx::query("INSERT INTO public.files(id,name,media_type,size_bytes,sha256,backend,storage_key,deleted_at)
        VALUES($1,'Synthetic.txt','text/plain',$2,$3,'disk',$4,now())")
        .bind(file).bind(bytes.len() as i64).bind(hex::encode(Sha256::digest(bytes))).bind(key)
        .execute(&mut *tx).await?;
    sqlx::query(
        "INSERT INTO public.document_attachments(id,document_id,active) VALUES($1,$2,false)",
    )
    .bind(file)
    .bind(doc)
    .execute(&mut *tx)
    .await?;
    sqlx::query(include_str!("../../deletion/cleanup.sql"))
        .bind(doc)
        .bind(vec![file])
        .execute(&mut *tx)
        .await?;
    sqlx::query("UPDATE public.documents SET resource_id='',deleted_at=now() WHERE id=$1")
        .bind(doc)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    let legacy = |id: Uuid| roots.legacy.join(&id.to_string()[..2]).join(id.to_string());
    for id in [doc, live, file] {
        let path = legacy(id);
        fs::create_dir_all(path.parent().unwrap())?;
        fs::write(path, bytes)?;
    }
    let retained = enqueue(&pool, doc, live).await?;
    drain(&pool, &roots, retained).await?;
    assert_eq!(fs::read(legacy(live))?, bytes);
    // A non-canonical locator never reaches either store. The fifth
    // failed attempt is terminal and does not expose the supplied path.
    let malformed = enqueue(&pool, doc, Uuid::new_v4()).await?;
    sqlx::query(
        "UPDATE public.document_automation_jobs SET attempts=4,
        payload=jsonb_set(payload,'{pointer}',to_jsonb($2::text)) WHERE id=$1",
    )
    .bind(malformed)
    .bind(format!("../{live}"))
    .execute(&pool)
    .await?;
    assert!(process_next(&pool, &roots, Some(malformed)).await?);
    assert!(!process_next(&pool, &roots, Some(malformed)).await?);
    assert!(
        sqlx::query_scalar::<_, bool>(
            "SELECT status='error' AND attempts=5 AND locked_at IS NULL
        AND position('..' in last_error)=0 FROM public.document_automation_jobs WHERE id=$1"
        )
        .bind(malformed)
        .fetch_one(&pool)
        .await?
    );
    assert_eq!(fs::read(legacy(live))?, bytes);
    for id in [doc, file] {
        let job: Uuid = sqlx::query_scalar(
            "UPDATE public.document_automation_jobs
            SET status='running',locked_at=now(),attempts=1
            WHERE kind='resource_cleanup' AND payload->>'pointer'=$1 RETURNING id",
        )
        .bind(id.to_string())
        .fetch_one(&pool)
        .await?;
        assert!(!process_next(&pool, &roots, Some(job)).await?);
        sqlx::query("UPDATE public.document_automation_jobs SET locked_at=now()-interval '11 minutes' WHERE id=$1")
            .bind(job).execute(&pool).await?;
        drain(&pool, &roots, job).await?;
        // Simulate a crash after removal and before acknowledgment.
        sqlx::query("UPDATE public.document_automation_jobs SET status='pending' WHERE id=$1")
            .bind(job)
            .execute(&pool)
            .await?;
        drain(&pool, &roots, job).await?;
    }
    assert!(!legacy(doc).exists());
    assert!(!managed.exists());
    assert_eq!(fs::read(legacy(file))?, bytes);
    assert!(
        sqlx::query_scalar::<_, bool>("SELECT purged_at IS NOT NULL FROM public.files WHERE id=$1")
            .bind(file)
            .fetch_one(&pool)
            .await?
    );
    Ok(())
}
