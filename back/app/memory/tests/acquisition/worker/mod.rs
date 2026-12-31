use super::*;
use crate::app::memory::router::tests::seed_agent;

#[tokio::test]
#[ignore = "requires synchronized disposable PostgreSQL"]
async fn postgres_memory_idle_workers_share_limits_without_holding_a_pool_slot()
-> Result<(), Box<dyn std::error::Error>> {
    use crate::{
        app::memory::projection::sources,
        core::{params, websocket::Wakeup},
    };
    use std::sync::atomic::{AtomicUsize, Ordering};

    let acquisitions = Arc::new(AtomicUsize::new(0));
    let count = acquisitions.clone();
    let pool = sqlx::postgres::PgPoolOptions::new()
        .max_connections(1)
        .acquire_timeout(Duration::from_secs(5))
        .before_acquire(move |_, _| {
            count.fetch_add(1, Ordering::SeqCst);
            Box::pin(async { Ok(true) })
        })
        .connect(&std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL")?)
        .await?;
    assert_eq!(
        sqlx::query_scalar::<_, String>("SELECT current_database()")
            .fetch_one(&pool)
            .await?,
        "rust_test"
    );
    let (idle, current) = indexing::automation_limits(&pool).await?;
    let shutdown = CancellationToken::new();
    let absent = Some(Uuid::new_v4());
    let round = || async {
        let before = acquisitions.load(Ordering::SeqCst);
        let (index, source, capture) = tokio::join!(
            indexing::tick(&pool, None, &shutdown, absent),
            sources::tick(&pool, absent),
            tick(&pool, None, &shutdown, absent),
        );
        assert_eq!(index?, Some(idle));
        assert_eq!(source?, idle);
        assert_eq!(capture?, idle);
        Ok::<_, sqlx::Error>(acquisitions.load(Ordering::SeqCst) - before)
    };
    let Wakeup::Observer(_, connected) = crate::core::websocket::store_wakeup() else { unreachable!() };
    let direct = round().await?;
    connected(&pool, true);
    // Three independent queue checks. The preference pair goes from three
    // direct reads to one coalesced cold load and zero reads on a warm tick.
    assert_eq!(round().await?, direct - 2);
    assert_eq!(round().await?, direct - 3);
    params::invalidate(&pool);
    assert_eq!(round().await?, direct - 2);

    let mut tx = pool.begin().await?;
    let changed = if current == 2 { 3 } else { 2 };
    sqlx::query("UPDATE public.params SET value=$1 WHERE name='MEMORY_AUTOMATION_MAX_ATTEMPTS'")
        .bind(changed.to_string())
        .execute(&mut *tx)
        .await?;
    assert_eq!(indexing::attempt_limit(&mut tx).await?, changed);
    assert_eq!(indexing::automation_limits(&pool).await?, (idle, current));
    tx.rollback().await?;
    connected(&pool, false);
    assert_eq!(round().await?, direct);
    Ok(())
}

#[tokio::test]
#[ignore = "requires synchronized disposable PostgreSQL"]
async fn postgres_memory_acquisition_rechecks_retry_budget_before_claiming()
-> Result<(), Box<dyn std::error::Error>> {
    let pool = PgPool::connect(&std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL")?).await?;
    let mut tx = pool.begin().await?;
    assert_eq!(
        sqlx::query_scalar::<_, String>("SELECT current_database()")
            .fetch_one(&mut *tx)
            .await?,
        "rust_test"
    );
    let limit = indexing::attempt_limit(&mut tx).await?;
    let id = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO public.memory_automation_jobs(id,kind,idempotency_key,payload,attempts)
         VALUES($1,'consolidate',$1::uuid::text,'{}',$2)",
    )
    .bind(id)
    .bind(limit)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;

    // Simulate the old, higher limit arriving just before invalidation.
    let exhausted = claim(&pool, limit + 1, Some(id)).await?.unwrap();
    assert!(exhausted.locked_at.is_none());
    let state: (String, i32, bool) = sqlx::query_as(
        "SELECT status,attempts,locked_at IS NULL FROM public.memory_automation_jobs WHERE id=$1",
    )
    .bind(id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(state, ("error".into(), limit, true));
    assert!(claim(&pool, limit + 1, Some(id)).await?.is_none());

    // A lower discovery budget must not terminalize a retry allowed by the live policy.
    if limit > 1 {
        sqlx::query(
            "UPDATE public.memory_automation_jobs SET status='pending',attempts=1 WHERE id=$1",
        )
        .bind(id)
        .execute(&pool)
        .await?;
        let retry = claim(&pool, 1, Some(id)).await?.unwrap();
        assert!(retry.locked_at.is_some());
        assert!(claim(&pool, limit, Some(id)).await?.is_none());
    }
    sqlx::query("DELETE FROM public.memory_automation_jobs WHERE id=$1")
        .bind(id)
        .execute(&pool)
        .await?;
    Ok(())
}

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
    // A long-running claim still owns the job while fresh heartbeats arrive.
    let token: DateTime<Utc> = sqlx::query_scalar(
        "UPDATE public.memory_automation_jobs SET locked_at=now()-interval '1 day',
         updated_at=now()-interval '26 minutes' WHERE id=$1 RETURNING locked_at",
    )
    .bind(job)
    .fetch_one(&pool)
    .await?;
    assert!(!renew(&pool, job, expired.locked_at.unwrap()).await?);
    assert!(renew(&pool, job, token).await?);
    assert!(claim(&pool, 5, Some(job)).await?.is_none());
    sqlx::query("UPDATE public.memory_automation_jobs SET updated_at=now()-interval '26 minutes' WHERE id=$1")
        .bind(job).execute(&pool).await?;
    process(&pool, job).await?;
    assert!(!renew(&pool, job, token).await?);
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
