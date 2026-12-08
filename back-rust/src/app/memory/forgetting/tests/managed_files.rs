use std::{fs, path::Path};

use super::{legacy_native::Scratch, *};
use crate::{
    app::memory::{ManagedCleanup, process_managed_cleanup, protect_storage_orphan},
    core::storage::{
        PurgeOutcome, file_key, purge_orphaned_file, purge_retired_file, retire_file_reference,
    },
};

const CONTENT: &str = "Synthetic immutable contact fixture";

async fn registered(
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
            agent,
            id: contact,
            source_ref: &format!("managed-fixture:{contact}"),
            title: "Contact synthétique".into(),
            metadata: json!({}),
            search_text: "Contact synthétique".into(),
            keywords: Vec::new(),
        },
        true,
    )
    .await?;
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
    let unrelated = Uuid::new_v4();
    for (id, should_retire) in [
        (live, false),
        (retired, true),
        (interrupted, true),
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
        "retained_document_attachments":[{"id":interrupted}],
    });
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
    tx.commit().await?;

    let mut trial = pool.begin().await?;
    let preview =
        forget_contact_memories(&mut trial, &editor, contact, no_external_references).await?;
    assert_eq!(preview.managed_cleanup_jobs.len(), 2);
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
        (1, 1)
    );
    assert_eq!(result.managed_cleanup_jobs.len(), 2);
    tx.commit().await?;
    let jobs: Vec<(Uuid, Uuid)> = sqlx::query_as(
        "SELECT id,resource_ref FROM galaris_memory_runtime.storage_cleanup WHERE id=ANY($1)",
    )
    .bind(&result.managed_cleanup_jobs)
    .fetch_all(&pool)
    .await?;
    let job_for = |id: Uuid| jobs.iter().find(|(_, value)| *value == id).unwrap().0;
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

    // Simulate process loss after Core committed and before Memory acknowledged.
    sqlx::query("UPDATE galaris_memory_runtime.storage_cleanup SET status='running',locked_at=now()-interval '6 minutes' WHERE id=$1")
        .bind(job_for(interrupted))
        .execute(&pool)
        .await?;
    assert_eq!(
        purge_retired_file(&pool, root, interrupted).await.unwrap(),
        PurgeOutcome::Removed,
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
