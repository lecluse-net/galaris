#[cfg(test)]
#[tokio::test]
#[ignore = "requires synchronized disposable PostgreSQL"]
async fn postgres_memory_findings_keep_all_candidates_above_threshold()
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
    let (agent, _, _) = seed_agent(&mut tx).await?;
    let (peer, _, _) = seed_agent(&mut tx).await?;
    let mut eligible = [(); 12].map(|_| Uuid::new_v4());
    eligible.sort();
    let [foreign, stale, below] = [(); 3].map(|_| Uuid::new_v4());
    let mut ids = eligible.to_vec();
    ids.extend([foreign, stale, below]);
    sqlx::query(
        "INSERT INTO public.memory_items (id,owner_agent_id,resource_id,content_hash)
         SELECT id,CASE WHEN id=$2 THEN $3::integer ELSE $4::integer END,id::text,repeat('a',64)
         FROM unnest($1::uuid[]) AS notes(id)",
    )
    .bind(&ids)
    .bind(foreign)
    .bind(peer)
    .bind(agent)
    .execute(&mut *tx)
    .await?;
    sqlx::query(
        "INSERT INTO public.memory_embedding_chunks
         (item_id,source_fingerprint,model_key,model_code,dimensions,chunk_index,text,embedding)
         SELECT id,CASE WHEN id=$2 THEN 'old' ELSE semantic_fingerprint END,
                'fixture','fixture',2,0,'passage',
                (CASE WHEN id=$3 THEN '[0,1]' ELSE '[1,0]' END)::public.vector
         FROM public.memory_items WHERE id=ANY($1)",
    )
    .bind(&ids)
    .bind(stale)
    .bind(below)
    .execute(&mut *tx)
    .await?;
    let notes = finding_candidates(&mut tx, agent, eligible[0], Some("fixture".into()), 0.9).await?;
    assert_eq!(notes.iter().map(|n| n.id).collect::<Vec<_>>(), eligible);
    tx.rollback().await?;
    Ok(())
}

#[cfg(test)]
#[tokio::test]
#[ignore = "requires synchronized disposable PostgreSQL"]
async fn postgres_memory_findings_deduplicate_reversed_pairs_per_revision()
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
    let (agent, _, _) = seed_agent(&mut tx).await?;
    let first = Uuid::new_v4();
    let second = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO public.memory_items (id,owner_agent_id,resource_id,revision,content_hash)
         VALUES($1,$3,$1::uuid::text,2,repeat('a',64)),($2,$3,$2::uuid::text,4,repeat('b',64))",
    )
    .bind(first)
    .bind(second)
    .bind(agent)
    .execute(&mut *tx)
    .await?;
    let pair = |primary, related| ProposedFinding {
        kind: "duplicate",
        primary,
        related: Some(related),
        score: Some(0.9),
        threshold: 0.8,
        action: "merge",
        details: serde_json::json!({}),
    };
    let proposals = [pair((first, 2), (second, 4)), pair((second, 4), (first, 2))];
    assert_eq!(propose_findings(&mut tx, &proposals).await?, 1);
    assert_eq!(propose_findings(&mut tx, &proposals).await?, 0);
    sqlx::query("UPDATE public.memory_items SET revision=3 WHERE id=$1")
        .bind(first)
        .execute(&mut *tx)
        .await?;
    assert_eq!(
        propose_findings(&mut tx, &[pair((first, 3), (second, 4))]).await?,
        1
    );
    tx.rollback().await?;
    Ok(())
}
