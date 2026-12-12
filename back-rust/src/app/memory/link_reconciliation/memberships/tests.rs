use crate::app::memory::{link_reconciliation::reconcile, router::tests::seed_agent};
use sqlx::PgPool;
use uuid::Uuid;

#[tokio::test]
#[ignore = "requires synchronized disposable PostgreSQL"]
async fn postgres_memory_link_reconciliation_preserves_exact_scopes_when_contacts_conflict()
-> Result<(), Box<dyn std::error::Error>> {
    let pool = PgPool::connect(&std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL")?).await?;
    let mut tx = pool.begin().await?;
    assert_eq!(
        sqlx::query_scalar::<_, String>("SELECT current_database()")
            .fetch_one(&mut *tx)
            .await?,
        "rust_test"
    );
    let (agent, user, _) = seed_agent(&mut tx).await?;
    // Converge any pre-existing fixtures before measuring our own deltas.
    let baseline = reconcile(&mut tx, user, None).await?;
    let [memory, topic, contact, other] = std::array::from_fn(|_| Uuid::new_v4());
    sqlx::query(
        "INSERT INTO public.memory_items(id,owner_agent_id,resource_id,title,content_hash)
         SELECT id,$1,id::text,'Synthetic memory',repeat('0',64) FROM unnest($2::uuid[]) AS u(id)",
    )
    .bind(agent)
    .bind(&[memory, topic, contact, other][..])
    .execute(&mut *tx)
    .await?;
    let mut work = [Uuid::new_v4(), Uuid::new_v4()];
    work.sort();
    sqlx::query(
        "WITH t AS (
            INSERT INTO public.topics(id,title,memory_item_id)
            VALUES(gen_random_uuid(),'Synthetic topic',$1) RETURNING id
         ), w AS (
            INSERT INTO public.work(id,agent_id,label,status,ai,cost,paused,topic_id,contact_memory_item_id)
            SELECT work_id,$2,'Synthetic observation','SUCCESS',false,0,false,t.id,$3
            FROM t CROSS JOIN unnest($4::uuid[]) AS u(work_id) RETURNING id
         )
         INSERT INTO public.memory_sources(id,item_id,work_id,source_kind,source_ref)
         SELECT gen_random_uuid(),$5,w.id,'work','work:'||w.id::text FROM w ORDER BY w.id DESC",
    )
    .bind(topic)
    .bind(agent)
    .bind(contact)
    .bind(&work[..])
    .bind(memory)
    .execute(&mut *tx)
    .await?;
    let created = reconcile(&mut tx, user, None).await?;
    assert_eq!(created.contact_memberships_created, 1);
    assert_eq!(created.topic_contact_memberships_created, 1);
    let read = "SELECT m.id,s.contact_item_id,m.source_ref FROM public.memory_topic_contact_items m
                JOIN public.memory_topic_contact_scopes s ON s.id=m.scope_id
                WHERE m.item_id=$1 ORDER BY m.source_ref";
    let (membership, owner, reference): (Uuid, Uuid, String) = sqlx::query_as(read)
        .bind(memory)
        .fetch_one(&mut *tx)
        .await?;
    assert_eq!(owner, contact);
    assert_eq!(reference, format!("work:{}", work[0]));
    let stable = reconcile(&mut tx, user, None).await?;
    assert_eq!(stable.topic_contact_memberships_updated, 0);
    assert_eq!(stable.contact_memberships_updated, 0);

    // Contradictory claims remove sole ownership while keeping both exact scopes.
    sqlx::query("UPDATE public.work SET contact_memory_item_id=$1 WHERE id=$2")
        .bind(other)
        .bind(work[0])
        .execute(&mut *tx)
        .await?;
    let split = reconcile(&mut tx, user, None).await?;
    assert_eq!(split.incomplete_sources, baseline.incomplete_sources + 1);
    assert_eq!(split.contact_memberships_removed, 1);
    assert_eq!(split.topic_contact_memberships_created, 1);
    assert_eq!(split.topic_contact_memberships_updated, 1);
    let rows: Vec<(Uuid, Uuid, String)> = sqlx::query_as(read)
        .bind(memory)
        .fetch_all(&mut *tx)
        .await?;
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0].1, other);
    assert_eq!(rows[1], (membership, contact, format!("work:{}", work[1])));

    // Swapping the two sources must not collide with their existing unique keys.
    sqlx::query(
        "UPDATE public.work SET contact_memory_item_id=CASE WHEN id=$1 THEN $3 ELSE $4 END
         WHERE id IN ($1,$2)",
    )
    .bind(work[0])
    .bind(work[1])
    .bind(contact)
    .bind(other)
    .execute(&mut *tx)
    .await?;
    let swapped = reconcile(&mut tx, user, None).await?;
    assert_eq!(swapped.topic_contact_memberships_updated, 2);
    let rows: Vec<(Uuid, Uuid, String)> = sqlx::query_as(read)
        .bind(memory)
        .fetch_all(&mut *tx)
        .await?;
    assert_eq!(rows[0], (membership, contact, reference));
    assert_eq!(rows[1].1, other);

    sqlx::query("UPDATE public.work SET contact_memory_item_id=NULL WHERE id=ANY($1)")
        .bind(&work[..])
        .execute(&mut *tx)
        .await?;
    let removed = reconcile(&mut tx, user, None).await?;
    assert_eq!(removed.topic_contact_memberships_removed, 2);
    assert!(sqlx::query_scalar::<_, bool>(
        "SELECT NOT EXISTS(SELECT FROM public.memory_topic_contact_scopes WHERE topic_item_id=$1)
           AND NOT EXISTS(SELECT FROM public.memory_links WHERE source_item_id=$1
                          AND relation_type='topic_involves_contact')",
    ).bind(topic).fetch_one(&mut *tx).await?);
    tx.rollback().await?;
    Ok(())
}
