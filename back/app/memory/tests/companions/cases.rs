#[cfg(test)]
#[tokio::test]
#[ignore = "requires synchronized disposable PostgreSQL"]
async fn postgres_memory_companion_batches_preserve_content_and_only_index_changes()
-> Result<(), Box<dyn std::error::Error>> {
    use crate::{
        app::memory::router::tests::seed_agent,
        core::{database, settings::Settings},
    };

    let settings = Settings::from_env()?;
    assert_eq!(settings.app_env, "test");
    assert_eq!(settings.database.name, "rust_test");
    let pool = database::pool(&settings.database);
    let mut tx = pool.begin().await?;
    let (_, owner, _) = seed_agent(&mut tx).await?;
    let (_, peer, _) = seed_agent(&mut tx).await?;
    let mut subjects: Vec<_> = (0..=BATCH).map(|_| (Uuid::new_v4(), "Folder")).collect();
    let nodes = companions(&mut tx, "folder", None, Some(owner), &subjects).await?;
    assert_eq!(nodes.len(), subjects.len());
    let ids: Vec<_> = nodes.values().copied().collect();
    let changed = nodes[&subjects[BATCH].0];
    let other = nodes[&subjects[0].0];
    sqlx::query(
        "UPDATE public.memory_items SET search_text='Retained text',content='Retained text',
                content_hash=$2,revision=3 WHERE id=$1",
    )
    .bind(changed)
    .bind(digest("Retained text"))
    .execute(&mut *tx)
    .await?;
    refresh_indexes(&mut tx, &ids).await?;
    let versions = "SELECT id,ctid::text FROM public.memory_items WHERE id=ANY($1) ORDER BY id";
    let before = sqlx::query_as::<_, (Uuid, String)>(versions)
        .bind(&ids)
        .fetch_all(&mut *tx)
        .await?;
    retire_folder_nodes(&mut tx, peer, &ids).await?;
    assert_eq!(
        companions(&mut tx, "folder", None, Some(owner), &subjects).await?,
        nodes
    );
    refresh_indexes(&mut tx, &ids).await?;
    let after = sqlx::query_as::<_, (Uuid, String)>(versions)
        .bind(&ids)
        .fetch_all(&mut *tx)
        .await?;
    assert_eq!(before, after);

    retire_folder_nodes(&mut tx, owner, &[changed]).await?;
    subjects[BATCH].1 = "Renamed";
    assert_eq!(
        companions(&mut tx, "folder", None, Some(owner), &subjects).await?,
        nodes
    );
    refresh_indexes(&mut tx, &[changed, changed, other]).await?;
    let restored: (String, i32, String) = sqlx::query_as(
        "SELECT title,revision,content FROM public.memory_items WHERE id=$1 AND deleted_at IS NULL",
    )
    .bind(changed)
    .fetch_one(&mut *tx)
    .await?;
    assert_eq!(restored, ("Renamed".into(), 3, "Retained text".into()));
    let jobs: Vec<String> = sqlx::query_scalar(
        "SELECT payload->>'source_fingerprint' FROM public.memory_automation_jobs
         WHERE kind='semantic_index' AND payload->>'item_id'=ANY($1)",
    )
    .bind(ids.iter().map(ToString::to_string).collect::<Vec<_>>())
    .fetch_all(&mut *tx)
    .await?;
    assert_eq!(jobs.len(), 2);
    assert_ne!(jobs[0], jobs[1]);
    tx.rollback().await?;
    Ok(())
}
