use std::{fs, path::Path};

use super::{legacy_native::Scratch, *};
use crate::{
    app::memory::{ManagedCleanup, process_managed_cleanup, protect_storage_orphan},
    core::storage::{
        PurgeOutcome, file_key, purge_orphaned_file, retire_file_reference,
    },
};

pub(super) const CONTENT: &str = "Synthetic immutable contact fixture";

pub(super) async fn registered(
    db: &mut PgConnection,
    root: &Path,
    id: Uuid,
    alias: &str,
) -> Result<(), Box<dyn std::error::Error>> {
    let path = root.join(file_key(id));
    fs::create_dir_all(path.parent().unwrap())?;
    fs::write(path, CONTENT)?;
    sqlx::query(
        "INSERT INTO public.files (id,name,media_type,size_bytes,sha256,backend,storage_key)
         VALUES($1,'Synthetic file','text/plain',$2,$3,'disk',$4)",
    )
    .bind(id)
    .bind(CONTENT.len() as i64)
    .bind(digest(CONTENT))
    .bind(file_key(id))
    .execute(&mut *db)
    .await?;
    sqlx::query("INSERT INTO public.file_aliases(id,file_id,uri) VALUES(gen_random_uuid(),$1,$2)")
        .bind(id)
        .bind(alias)
        .execute(db)
        .await?;
    Ok(())
}

async fn no_external_references(_: &mut PgConnection, _: i32, _: Uuid) -> Result<(), sqlx::Error> {
    Ok(())
}

#[tokio::test]
#[ignore = "requires synchronized disposable Rust integration PostgreSQL and synthetic scratch"]
async fn postgres_memory_contact_managed_manifests_purge_only_retired_owned_intents()
-> Result<(), Box<dyn std::error::Error>> {
    let settings = Settings::from_env()?;
    assert_eq!(settings.app_env, "test");
    assert_eq!(settings.database.name, "rust_test");
    let pool = database::pool(&settings.database);
    prepare_cleanup_fixture(&pool).await?;
    let scratch = Scratch::new()?;
    let root = &scratch.0;
    let mut tx = pool.begin().await?;
    sqlx::query("INSERT INTO public.file_stores(id,code) VALUES(gen_random_uuid(),'disk') ON CONFLICT(code) DO NOTHING")
        .execute(&mut *tx).await?;
    let store: Uuid = sqlx::query_scalar("SELECT id FROM public.file_stores WHERE code='disk'")
        .fetch_one(&mut *tx)
        .await?;
    fs::write(root.join(".store-uuid"), store.to_string())?;
    let (agent, owner, email) = seed_agent(&mut tx).await?;
    let role = role(&mut tx, owner, &["CONTACT_EDIT", "MEMORY_EDIT"], true).await?;
    let editor = actor(owner, email, role);
    let contact = Uuid::new_v4();
    sync_contact_projection(
        &mut tx,
        ContactProjection {
            user: None,
            agent,
            id: contact,
            source_ref: &format!("managed-fixture:{contact}"),
            title: "Contact synthétique".into(),
            metadata: json!({}),
            html: CONTENT.into(),
            keywords: Vec::new(),
        },
        true,
    )
    .await?;
    let generated: String = sqlx::query_scalar("SELECT resource_id FROM public.memory_items WHERE id=$1")
        .bind(contact).fetch_one(&mut *tx).await?;
    let generated = Uuid::parse_str(&generated)?;
    let note = items::create(
        &mut tx,
        agent,
        owner,
        &draft("Une pièce jointe synthétique"),
        false,
    )
    .await?;
    seal(&mut tx, agent, contact, note, "fixture:managed").await?;
    let live = Uuid::new_v4();
    let retired = Uuid::new_v4();
    let interrupted = Uuid::new_v4();
    let archived_after = Uuid::new_v4();
    let body = Uuid::new_v4();
    let revision = Uuid::new_v4();
    let shared_revision = Uuid::new_v4();
    let unrelated = Uuid::new_v4();
    for (id, should_retire) in [
        (live, false),
        (retired, true),
        (interrupted, true),
        (archived_after, true),
        (body, true),
        (revision, true),
        (shared_revision, true),
        (generated, true),
        (unrelated, true),
    ] {
        let alias = format!("document://{}/attachments/{id}", Uuid::new_v4());
        registered(&mut tx, root, id, &alias).await?;
        if should_retire {
            assert_eq!(
                retire_file_reference(&mut tx, root, &alias, Some(owner))
                    .await
                    .unwrap(),
                [id],
            );
        }
    }

    let manifest = json!({
        "document_attachments":[{"id":live},{"id":retired}],
        "retained_document_attachments":[{"id":interrupted},{"id":archived_after}],
    });
    let shared_note = items::create(&mut tx, agent, owner, &draft("Partage de test"), false).await?;
    let survivor = items::create(&mut tx, agent, owner, &draft("Survivant de test"), false).await?;
    seal(&mut tx, agent, contact, shared_note, "fixture:shared-revision").await?;
    for (item, file) in [(note, revision), (shared_note, shared_revision)] {
        sqlx::query("UPDATE public.memory_revisions SET resource_id=$2,content_hash=$3,content=NULL WHERE item_id=$1")
            .bind(item).bind(file.to_string()).bind(digest(CONTENT))
            .execute(&mut *tx).await?;
    }
    for (item, file) in [(note, body), (survivor, shared_revision)] {
        sqlx::query("UPDATE public.memory_items SET resource_id=$2,content_hash=$3,content=NULL WHERE id=$1")
            .bind(item).bind(file.to_string()).bind(digest(CONTENT))
            .execute(&mut *tx).await?;
    }
    sqlx::query("UPDATE public.memory_items SET metadata=$2 WHERE id=$1")
        .bind(note)
        .bind(json!({"document_attachments":[{"id":Uuid::new_v4()}]}))
        .execute(&mut *tx)
        .await?;
    assert!(matches!(
        forget_contact_memories(&mut tx, &editor, contact, must_not_clear).await,
        Err(ContactForgetError::UnsupportedStorage)
    ));
    sqlx::query("UPDATE public.memory_items SET metadata=$2 WHERE id=$1")
        .bind(note)
        .bind(&manifest)
        .execute(&mut *tx)
        .await?;
    sqlx::query("UPDATE public.memory_items SET content_hash=$2 WHERE id=$1")
        .bind(note).bind(digest("Different synthetic payload"))
        .execute(&mut *tx).await?;
    assert!(matches!(
        forget_contact_memories(&mut tx, &editor, contact, must_not_clear).await,
        Err(ContactForgetError::UnsupportedStorage)
    ));
    sqlx::query("UPDATE public.memory_items SET content_hash=$2 WHERE id=$1")
        .bind(note).bind(digest(CONTENT)).execute(&mut *tx).await?;
    tx.commit().await?;

    let mut trial = pool.begin().await?;
    let preview =
        forget_contact_memories(&mut trial, &editor, contact, no_external_references).await?;
    assert_eq!(preview.managed_cleanup_jobs.len(), 6);
    for job in &preview.managed_cleanup_jobs {
        assert_eq!(
            process_managed_cleanup(&pool, root, Some(*job)).await?,
            ManagedCleanup::Idle,
        );
    }
    assert!(root.join(file_key(retired)).is_file());
    trial.rollback().await?;
    let mut tx = pool.begin().await?;
    let result = forget_contact_memories(&mut tx, &editor, contact, no_external_references).await?;
    assert_eq!(
        (result.forgotten_memories, result.resources_deleted),
        (2, 1)
    );
    assert_eq!(result.managed_cleanup_jobs.len(), 6);
    tx.commit().await?;
    let jobs: Vec<(Uuid, Uuid)> = sqlx::query_as(
        "SELECT id,resource_ref FROM galaris_memory_runtime.storage_cleanup WHERE id=ANY($1)",
    )
    .bind(&result.managed_cleanup_jobs)
    .fetch_all(&pool)
    .await?;
    let job_for = |id: Uuid| jobs.iter().find(|(_, value)| *value == id).unwrap().0;
    assert!(!jobs.iter().any(|(_, file)| *file == generated));
    assert_eq!(fs::read_to_string(root.join(file_key(generated)))?, CONTENT);
    assert!(!sqlx::query_scalar::<_, bool>(
        "SELECT EXISTS(SELECT FROM galaris_memory_runtime.storage_cleanup
          WHERE kind='legacy_memory_forget' AND resource_ref=ANY($1))",
    )
    .bind([body, revision, shared_revision])
    .fetch_one(&pool).await?);
    for file in [body, revision] {
        assert_eq!(
            process_managed_cleanup(&pool, root, Some(job_for(file))).await?,
            ManagedCleanup::Removed
        );
        assert!(!root.join(file_key(file)).exists());
    }
    assert_eq!(
        process_managed_cleanup(&pool, root, Some(job_for(shared_revision))).await?,
        ManagedCleanup::Retained
    );
    assert_eq!(
        purge_orphaned_file(&pool, root, shared_revision, protect_storage_orphan)
            .await
            .unwrap(),
        None
    );
    assert_eq!(fs::read_to_string(root.join(file_key(shared_revision)))?, CONTENT);
    sqlx::query("CREATE SCHEMA IF NOT EXISTS galaris_migration")
        .execute(&pool).await?;
    sqlx::query(
        "CREATE TABLE IF NOT EXISTS galaris_migration.typed_document_sources (
            source text NOT NULL,identity uuid NOT NULL,snapshot jsonb NOT NULL,
            digest text NOT NULL,PRIMARY KEY(source,identity))",
    )
    .execute(&pool).await?;
    let mut archive_writer = pool.begin().await?;
    sqlx::query(
        "INSERT INTO galaris_migration.typed_document_sources(source,identity,snapshot,digest)
         VALUES ('dataset_attachments',$1,$2,$3)",
    )
    .bind(archived_after)
    .bind(json!({"file_id": archived_after}))
    .bind(digest(CONTENT))
    .execute(&mut *archive_writer).await?;
    let archive_job = job_for(archived_after);
    assert_eq!(
        process_managed_cleanup(&pool, root, Some(archive_job)).await?,
        ManagedCleanup::Deferred
    );
    archive_writer.commit().await?;
    sqlx::query("UPDATE galaris_memory_runtime.storage_cleanup SET available_at=now() WHERE id=$1")
        .bind(archive_job).execute(&pool).await?;
    assert_eq!(
        process_managed_cleanup(&pool, root, Some(archive_job)).await?,
        ManagedCleanup::Retained
    );
    assert_eq!(fs::read_to_string(root.join(file_key(archived_after)))?, CONTENT);
    assert_eq!(
        purge_orphaned_file(&pool, root, retired, protect_storage_orphan)
            .await
            .unwrap(),
        None,
    );
    assert_eq!(fs::read_to_string(root.join(file_key(retired)))?, CONTENT);
    assert_eq!(
        process_managed_cleanup(&pool, root, Some(job_for(retired))).await?,
        ManagedCleanup::Removed,
    );
    assert_eq!(
        process_managed_cleanup(&pool, root, Some(job_for(retired))).await?,
        ManagedCleanup::Idle,
    );
    assert_eq!(fs::read_to_string(root.join(file_key(live)))?, CONTENT);
    assert_eq!(fs::read_to_string(root.join(file_key(unrelated)))?, CONTENT);
    assert!(!root.join(file_key(retired)).exists());
    assert!(sqlx::query_scalar::<_, bool>(
        "SELECT purged_at IS NOT NULL FROM public.files WHERE id=$1",
    ).bind(retired).fetch_one(&pool).await?);
    assert!(sqlx::query_scalar::<_, bool>(
        "SELECT f.deleted_at IS NULL AND f.purged_at IS NULL AND EXISTS(
            SELECT FROM public.file_aliases a WHERE a.file_id=f.id) FROM public.files f WHERE f.id=$1",
    ).bind(live).fetch_one(&pool).await?);

    // Fail acknowledgement after Core commits. The confirmed unlink must
    // count for this call and replay must not count it a second time.
    sqlx::query(&format!(
        "CREATE FUNCTION galaris_memory_runtime.test_reject_cleanup_ack()
         RETURNS trigger LANGUAGE plpgsql AS $$
         BEGIN
           IF NEW.resource_ref='{interrupted}'::uuid AND NEW.status='success' THEN
               RAISE EXCEPTION 'synthetic acknowledgement failure';
           END IF;
           RETURN NEW;
         END $$"
    ))
    .execute(&pool).await?;
    sqlx::query(
        "CREATE TRIGGER test_reject_cleanup_ack BEFORE UPDATE ON galaris_memory_runtime.storage_cleanup
         FOR EACH ROW EXECUTE FUNCTION galaris_memory_runtime.test_reject_cleanup_ack()",
    )
    .execute(&pool).await?;
    assert_eq!(
        process_managed_cleanup(&pool, root, Some(job_for(interrupted))).await?,
        ManagedCleanup::Removed,
    );
    assert!(!root.join(file_key(interrupted)).exists());
    sqlx::query("DROP TRIGGER test_reject_cleanup_ack ON galaris_memory_runtime.storage_cleanup")
        .execute(&pool).await?;
    sqlx::query("DROP FUNCTION galaris_memory_runtime.test_reject_cleanup_ack()")
        .execute(&pool).await?;
    assert_eq!(
        sqlx::query(
            "UPDATE galaris_memory_runtime.storage_cleanup
             SET locked_at=now()-interval '6 minutes' WHERE id=$1 AND status='running'"
        )
        .bind(job_for(interrupted))
        .execute(&pool)
        .await?
        .rows_affected(),
        1
    );
    assert_eq!(
        process_managed_cleanup(&pool, root, Some(job_for(interrupted))).await?,
        ManagedCleanup::Absent,
    );
    assert_eq!(
        process_managed_cleanup(&pool, root, Some(job_for(interrupted))).await?,
        ManagedCleanup::Idle,
    );
    let mut retry = pool.begin().await?;
    assert!(matches!(
        forget_contact_memories(&mut retry, &editor, contact, must_not_clear).await,
        Err(ContactForgetError::NotFound)
    ));
    retry.rollback().await?;
    assert_eq!(
        purge_orphaned_file(&pool, root, unrelated, protect_storage_orphan)
            .await
            .unwrap(),
        Some(PurgeOutcome::Removed),
    );
    assert!(!root.join(file_key(unrelated)).exists());
    Ok(())
}
