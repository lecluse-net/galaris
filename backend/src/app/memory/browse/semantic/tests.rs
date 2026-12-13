use super::*;
use crate::{
    app::memory::router::tests::{bind_chat_catalogue, seed_agent},
    core::{database, settings::Settings},
};

async fn seed_projection(
    db: &mut PgConnection,
    agent: i32,
    key: &str,
) -> Result<Uuid, sqlx::Error> {
    let id = Uuid::new_v4();
    sqlx::query(
        "WITH item AS (
            INSERT INTO public.memory_items
                (id, owner_agent_id, resource_id, revision, title, content_hash, semantic_fingerprint)
            VALUES ($1, $2, $1::uuid::text, 2, 'Synthetic record', repeat('a',64), repeat('b',64))
            RETURNING id, semantic_fingerprint
        ), manifest AS (
            INSERT INTO public.memory_embedding_manifests
                (item_id, source_fingerprint, model_key, index_version, dimensions,
                 chunk_count, source_word_count, indexed_word_count)
            SELECT id, semantic_fingerprint, $3, $4, 3, 4, 20, 20 FROM item
            RETURNING *
        )
        INSERT INTO public.memory_embedding_chunks
            (item_id, source_fingerprint, model_key, model_code, dimensions, chunk_index,
             locator, text, embedding)
        SELECT item_id, source_fingerprint, model_key, 'fixture', dimensions, i,
               jsonb_build_object('block_start', i), 'passage ' || i, v::public.vector
        FROM manifest CROSS JOIN (VALUES
            (0,'[0,1,0]'), (1,'[1,0,0]'), (2,'[1,1,0]'), (3,'[-1,0,0]')
        ) chunks(i,v)",
    )
    .bind(id)
    .bind(agent)
    .bind(key)
    .bind(i32::from(INDEX_VERSION))
    .execute(db)
    .await?;
    Ok(id)
}

#[tokio::test]
#[ignore = "requires the synchronized disposable Rust integration database"]
async fn postgres_complete_current_semantic_candidates() -> Result<(), Box<dyn std::error::Error>> {
    let settings = Settings::from_env()?;
    assert_eq!(settings.app_env, "test");
    assert_eq!(settings.database.name, "rust_test");
    let pool = database::pool(&settings.database);
    let mut db = pool.begin().await?;
    sqlx::query("SET LOCAL jit = off").execute(&mut *db).await?;
    let (agent, _, _) = seed_agent(&mut db).await?;
    let (other, _, _) = seed_agent(&mut db).await?;
    let probe = Probe {
        key: "c".repeat(64),
        vector: vec![1.0, 0.0, 0.0],
    };
    let criteria = json!({
        "kinds":["memory"], "literal":"unrelated", "folded":"unrelated",
        "target":Utc::now(), "exclude_temporal":false, "personal_subject":false,
        "exclude_managed":false, "exclude_topic":false, "exclude_agent":false,
        "strict_contact":false
    });
    seed_projection(&mut db, other, &probe.key).await?;
    let other_model = seed_projection(&mut db, agent, &"d".repeat(64)).await?;
    assert!(!available(&mut db, agent, &criteria, false, &probe.key).await?);

    let id = seed_projection(&mut db, agent, &probe.key).await?;
    assert!(available(&mut db, agent, &criteria, false, &probe.key).await?);
    let hits = probe.nearest(&mut db, agent, &criteria, false).await?;
    assert_eq!(hits.len(), 1);
    let hit = &hits[0];
    assert!(hit.partial_index);
    sqlx::query("UPDATE public.memory_items SET deleted_at=now() WHERE id=$1")
        .bind(other_model)
        .execute(&mut *db)
        .await?;
    // Public projections seeded by other suites are outside this assertion.
    let mut personal = criteria.clone();
    personal["exclude_managed"] = json!(true);
    assert!(!probe.nearest(&mut db, agent, &personal, false).await?[0].partial_index);
    assert_eq!((hit.id, hit.revision, hit.lock_version), (id, 2, 1));
    assert_eq!(hit.title, "Synthetic record");
    assert_eq!(hit.fingerprint, "b".repeat(64));
    assert_eq!(hit.content_hash, "a".repeat(64));
    assert_eq!(hit.distance, 0.0);
    assert_eq!(hit.embedding, probe.vector);
    assert_eq!(
        hit.passages
            .iter()
            .map(|p| p.chunk_index)
            .collect::<Vec<_>>(),
        [1, 2, 0]
    );
    assert_eq!(hit.passages[0].text, "passage 1");
    assert_eq!(hit.passages[0].locator["block_start"], 1);

    let mismatch = Probe {
        key: probe.key.clone(),
        vector: vec![1.0, 0.0],
    };
    assert!(
        mismatch
            .nearest(&mut db, agent, &criteria, false)
            .await?
            .is_empty()
    );
    for sql in [
        "UPDATE public.memory_items SET semantic_fingerprint=repeat('f',64) WHERE id=$1",
        "UPDATE public.memory_items SET valid_until=now() WHERE id=$1",
        "UPDATE public.memory_items SET temporal='{\"month\":12}' WHERE id=$1",
        "UPDATE public.memory_embedding_manifests SET index_version=0 WHERE item_id=$1",
        "DELETE FROM public.memory_embedding_chunks WHERE item_id=$1 AND chunk_index=3",
        "UPDATE public.memory_embedding_chunks SET embedding='[0,0,0]' WHERE item_id=$1 AND chunk_index=3",
        "UPDATE public.memory_embedding_chunks SET embedding='[1,0]' WHERE item_id=$1 AND chunk_index=3",
    ] {
        sqlx::query("SAVEPOINT change_source")
            .execute(&mut *db)
            .await?;
        sqlx::query(sql).bind(id).execute(&mut *db).await?;
        assert!(
            !available(&mut db, agent, &criteria, false, &probe.key).await?,
            "{sql}"
        );
        assert!(
            probe
                .nearest(&mut db, agent, &criteria, false)
                .await?
                .is_empty(),
            "{sql}"
        );
        sqlx::query("ROLLBACK TO change_source")
            .execute(&mut *db)
            .await?;
    }
    let message = bind_chat_catalogue(&mut db, agent, id).await?;
    assert!(available(&mut db, agent, &criteria, false, &probe.key).await?);
    assert_eq!(
        probe.nearest(&mut db, agent, &criteria, false).await?[0].id,
        id
    );
    sqlx::query("DELETE FROM public.messenger_message_files WHERE message_id=$1")
        .bind(message)
        .execute(&mut *db)
        .await?;
    assert!(!available(&mut db, agent, &criteria, false, &probe.key).await?);
    assert!(
        probe
            .nearest(&mut db, agent, &criteria, false)
            .await?
            .is_empty()
    );
    db.rollback().await?;
    Ok(())
}
