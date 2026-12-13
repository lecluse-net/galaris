use super::*;
use crate::app::memory::router::tests::seed_agent;

async fn fixture(
    tx: &mut Tx<'_>,
    agent: i32,
    user: i32,
    contact: Option<Uuid>,
    answer: &str,
    fact: Value,
) -> Result<(Uuid, Uuid), sqlx::Error> {
    let work = Uuid::new_v4();
    sqlx::query("INSERT INTO public.work(id,label,agent_id,requester_user_id,ai,cost,objective,status,data,
            execution_result,contact_memory_item_id)
        VALUES($1,'Synthetic policy',$2,$3,false,0,repeat('Synthetic objective ',10),'SUCCESS',$4,$5,$6)")
        .bind(work).bind(agent).bind(user).bind(json!({"language":"en","memory_capture":true}))
        .bind(json!({"success":true,"result":answer,"tools_used":["memory_search"]})).bind(contact)
        .execute(&mut **tx).await?;
    let mut payload = enqueue::eligible(tx, work)
        .await?
        .expect("eligible capture");
    payload["atomic_facts"] = json!([fact]);
    let job = sqlx::query_scalar(
        "INSERT INTO public.memory_automation_jobs(id,kind,idempotency_key,payload)
        VALUES(gen_random_uuid(),'work_capture',$1,$2) RETURNING id",
    )
    .bind(format!("work_capture:{work}"))
    .bind(payload)
    .fetch_one(&mut **tx)
    .await?;
    Ok((work, job))
}

async fn process(pool: &PgPool, id: Uuid) -> Result<(), sqlx::Error> {
    assert_eq!(
        tick(pool, None, &CancellationToken::new(), Some(id)).await?,
        Duration::ZERO
    );
    let status: (String, bool, Option<String>) = sqlx::query_as(
        "SELECT status,locked_at IS NULL,last_error FROM public.memory_automation_jobs WHERE id=$1",
    )
    .bind(id)
    .fetch_one(pool)
    .await?;
    assert_eq!(status, ("success".into(), true, None));
    Ok(())
}

#[tokio::test]
#[ignore = "requires synchronized disposable PostgreSQL"]
async fn postgres_memory_work_capture_replays_checkpoint_and_isolates_corrections_by_contact()
-> Result<(), Box<dyn std::error::Error>> {
    let pool = PgPool::connect(&std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL")?).await?;
    assert_eq!(
        sqlx::query_scalar::<_, String>("SELECT current_database()")
            .fetch_one(&pool)
            .await?,
        "rust_test"
    );
    let mut tx = pool.begin().await?;
    let (agent, user, _) = seed_agent(&mut tx).await?;
    let first = Uuid::new_v4();
    let second = Uuid::new_v4();
    for id in [first, second] {
        sqlx::query("INSERT INTO public.memory_items(id,owner_agent_id,resource_id,content_hash,
            source_managed,managed_source_kind,managed_source_ref,read_only)
            VALUES($1,$2,$1::uuid::text,repeat('a',64),true,'messenger_contact',$1::uuid::text,true)")
            .bind(id).bind(agent).execute(&mut *tx).await?;
    }
    let fact = |value: &str| json!({"subject_ref":format!("galaris://agent/{agent}"),"predicate":"deployment_day","value":value});
    let (work, job) = fixture(
        &mut tx,
        agent,
        user,
        Some(first),
        "Confirmed Friday.",
        fact("Friday"),
    )
    .await?;
    let (foreign, other) = fixture(
        &mut tx,
        agent,
        user,
        Some(second),
        "Correction to Monday.",
        fact("Monday"),
    )
    .await?;
    let (corrected, revision) = fixture(
        &mut tx,
        agent,
        user,
        Some(first),
        "Actually Thursday.",
        fact("Thursday"),
    )
    .await?;
    let (revoked, stale) =
        fixture(&mut tx, agent, user, None, "Obsolete.", fact("Discarded")).await?;
    sqlx::query(
        "UPDATE public.work SET data=jsonb_build_object('memory_capture',false) WHERE id=$1",
    )
    .bind(revoked)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    let expired = claim(&pool, 5, Some(job)).await?.unwrap();
    assert!(claim(&pool, 5, Some(job)).await?.is_none());
    sqlx::query("UPDATE public.memory_automation_jobs SET locked_at=now()-interval '26 minutes' WHERE id=$1")
        .bind(job).execute(&pool).await?;
    process(&pool, job).await?;
    let mut tx = pool.begin().await?;
    assert!(!expired.locked(&mut tx).await?);
    tx.rollback().await?;
    process(&pool, other).await?;
    process(&pool, revision).await?;
    process(&pool, stale).await?;
    sqlx::query("UPDATE public.memory_automation_jobs SET status='pending' WHERE id=$1")
        .bind(revision)
        .execute(&pool)
        .await?;
    process(&pool, revision).await?;
    let rows: Vec<(String, String, Uuid, Uuid, Uuid)> = sqlx::query_as(
        "SELECT c.source_ref,c.action,c.target_item_id,s.item_id,a.contact_item_id
         FROM public.memory_candidates c
         JOIN public.memory_sources s ON s.work_id IS NOT NULL AND s.source_ref=c.source_ref
           AND s.item_id=(c.metadata->>'result_memory_id')::uuid
         JOIN public.memory_contact_items a ON a.item_id=s.item_id
         WHERE c.agent_id=$1 AND c.status='accepted' AND c.metadata->>'capture_version'='2'",
    )
    .bind(agent)
    .fetch_all(&pool)
    .await?;
    assert_eq!(rows.len(), 3);
    let memory = |id: Uuid| rows.iter().find(|r| r.0 == format!("work:{id}")).unwrap();
    let original = memory(work);
    assert_eq!(original.4, first);
    assert_eq!(memory(foreign).1, "create");
    assert_eq!(memory(foreign).4, second);
    let correction = memory(corrected);
    assert_eq!(correction.1, "contradict");
    assert_eq!(correction.2, original.3);
    assert_ne!(correction.3, original.3);
    let links: Vec<(Uuid, Uuid)> = sqlx::query_as(
        "SELECT source_item_id,target_item_id FROM public.memory_links
        WHERE created_by_agent_id=$1 AND relation_type='contradicts'",
    )
    .bind(agent)
    .fetch_all(&pool)
    .await?;
    assert_eq!(links, vec![(original.3, correction.3)]);
    assert!(
        !sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS(SELECT FROM public.memory_candidates WHERE source_ref=$1)"
        )
        .bind(format!("work:{revoked}"))
        .fetch_one(&pool)
        .await?
    );
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM public.llm_calls WHERE agent_id=$1")
            .bind(agent)
            .fetch_one(&pool)
            .await?,
        0
    );
    Ok(())
}
