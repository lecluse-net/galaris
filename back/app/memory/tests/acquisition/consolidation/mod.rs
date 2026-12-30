use super::*;
use crate::app::memory::router::tests::seed_agent;

async fn candidate(
    db: &mut PgConnection,
    agent: i32,
    action: &str,
    content: &str,
) -> Result<Uuid, sqlx::Error> {
    let id = Uuid::new_v4();
    sqlx::query("INSERT INTO public.memory_candidates(id,agent_id,action,title,content,source_kind,source_ref,idempotency_key)
        VALUES($1,$2,$3,'Synthetic pending note',$4,'interrupted_runtime',$5,$5)")
        .bind(id).bind(agent).bind(action).bind(content).bind(id.to_string()).execute(db).await?;
    Ok(id)
}

#[tokio::test]
#[ignore = "requires synchronized disposable Rust integration database"]
async fn postgres_memory_consolidation_resumes_once_and_isolates_agents_and_invalid_entries()
-> Result<(), sqlx::Error> {
    let pool =
        sqlx::PgPool::connect(&std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL").unwrap())
            .await?;
    let mut tx = pool.begin().await?;
    assert_eq!(
        sqlx::query_scalar::<_, String>("SELECT current_database()")
            .fetch_one(&mut *tx)
            .await?,
        "rust_test"
    );
    let (agent, _, _) = seed_agent(&mut tx).await?;
    let (peer, _, _) = seed_agent(&mut tx).await?;
    let note = "A durable observation from an interrupted acquisition.";
    let other = candidate(&mut tx, peer, "create", note).await?;
    let bad = candidate(&mut tx, agent, "link", "Missing target").await?;
    let first = candidate(&mut tx, agent, "create", note).await?;
    let second = candidate(&mut tx, agent, "create", note).await?;
    let rejected = candidate(&mut tx, agent, "create", "Contact synthetic@example.org").await?;
    let skip = candidate(&mut tx, agent, "skip", "Not a fact").await?;
    sqlx::query(
        "UPDATE public.memory_candidates SET created_at=now()-interval '1 minute' WHERE id=$1",
    )
    .bind(first)
    .execute(&mut *tx)
    .await?;
    assert_eq!(batch(&mut tx, agent).await?, (4, 1));
    assert_eq!(batch(&mut tx, agent).await?, (0, 1));
    let state:Vec<(Uuid,String,Option<Uuid>,bool)>=sqlx::query_as(
        "SELECT id,status,target_item_id,reviewed_at IS NOT NULL FROM public.memory_candidates WHERE agent_id=ANY($1)")
        .bind(vec![agent,peer]).fetch_all(&mut *tx).await?;
    let item = state.iter().find(|r| r.0 == first).unwrap().2.unwrap();
    for (id, status, target, done) in [
        (other, "pending", None, false),
        (bad, "pending", None, false),
        (first, "accepted", Some(item), true),
        (second, "merged", Some(item), true),
        (rejected, "rejected", None, true),
        (skip, "rejected", None, true),
    ] {
        assert!(
            state.contains(&(id, status.into(), target, done)),
            "Expected {id} to be {status}, found {state:?}"
        );
    }
    let text:String=sqlx::query_scalar("SELECT content FROM public.memory_candidates WHERE id=$1 AND metadata->>'rejection_reason'='contact_coordinates'")
        .bind(rejected).fetch_one(&mut *tx).await?;
    assert!(!text.contains("synthetic@example.org"));
    let persisted:(String,i64,i64,i64)=sqlx::query_as("SELECT m.search_text,
        (SELECT count(*) FROM public.memory_revisions WHERE item_id=m.id),
        (SELECT count(*) FROM public.memory_sources WHERE item_id=m.id),
        (SELECT count(*) FROM public.memory_automation_jobs WHERE kind='semantic_index' AND payload->>'item_id'=m.id::text)
        FROM public.memory_items m WHERE m.id=$1 AND m.owner_agent_id=$2").bind(item).bind(agent).fetch_one(&mut *tx).await?;
    assert_eq!(persisted, (note.into(), 1, 2, 1));
    let update = candidate(&mut tx, agent, "update", "Validated during testing.").await?;
    let stale = candidate(&mut tx, agent, "update", "Obsolete change.").await?;
    for (id, revision) in [(update, 1), (stale, 7)] {
        sqlx::query(
            "UPDATE public.memory_candidates SET target_item_id=$2, metadata=$3 WHERE id=$1",
        )
        .bind(id)
        .bind(item)
        .bind(json!({"target_revision":revision,"memory_extraction_action":"ENRICH"}))
        .execute(&mut *tx)
        .await?;
    }
    assert_eq!(batch(&mut tx, agent).await?, (1, 2));
    let correction = candidate(
        &mut tx,
        agent,
        "contradict",
        "A subsequent observation conflicts with the original.",
    )
    .await?;
    sqlx::query("UPDATE public.memory_candidates SET target_item_id=$2,metadata=$3 WHERE id=$1")
        .bind(correction)
        .bind(item)
        .bind(json!({"target_revision":2}))
        .execute(&mut *tx)
        .await?;
    assert_eq!(batch(&mut tx, agent).await?, (1, 2));
    let (version, updated, other): (i32, String, Uuid) = sqlx::query_as(
        "SELECT m.revision,m.search_text,l.target_item_id
        FROM public.memory_items m JOIN public.memory_links l ON l.source_item_id=m.id
        WHERE m.id=$1 AND l.relation_type='contradicts' AND NOT l.suggested",
    )
    .bind(item)
    .fetch_one(&mut *tx)
    .await?;
    assert_eq!(version, 2);
    assert!(updated.contains(note) && updated.contains("Validated during testing."));
    assert!(!updated.contains("Obsolete change."));
    assert_ne!(other, item);
    assert_eq!(batch(&mut tx, agent).await?, (0, 2));
    tx.rollback().await
}
