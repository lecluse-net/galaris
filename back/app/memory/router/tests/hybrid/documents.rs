use super::*;
use indexing::documents::{Scope, fact_target, refresh};

pub(super) async fn exercise(
    pool: &PgPool,
    agent: i32,
    client: &reqwest::Client,
    endpoint: &str,
    token: &str,
) -> (Uuid, Uuid) {
    let id = Uuid::new_v4();
    let mut tx = pool.begin().await.unwrap();
    let share: Uuid = sqlx::query_scalar(
        "WITH config AS (
             INSERT INTO public.share_configs(id,resource_kind)
             VALUES(gen_random_uuid(),'document') RETURNING id
         )
         INSERT INTO public.documents(id,share_id,share_kind,title,owner_agent_id,provider_code,
             resource_id,content,content_hash,content_profile_version,search_text,
             summary_resource_id,summary_content,summary_content_hash,summary_size_bytes)
         SELECT $1,id,'document','Atlas',$2,'native',$1::uuid::text,$3,
                encode(sha256(convert_to($3,'UTF8')),'hex'),1,'Port Un bassin',
                'summary',$4,encode(sha256(convert_to($4,'UTF8')),'hex'),octet_length($4::text)
         FROM config RETURNING share_id",
    )
    .bind(id)
    .bind(agent)
    .bind("<h1>Port</h1><p>Un bassin</p>")
    .bind("<p>Une synthèse</p>")
    .fetch_one(&mut *tx)
    .await
    .unwrap();
    for _ in 0..2 {
        refresh(&mut tx, Scope::Targets(&[id]))
            .await
            .unwrap();
    }
    let jobs: Vec<Uuid> = sqlx::query_scalar(
        "SELECT id FROM public.memory_automation_jobs WHERE kind='semantic_index'
         AND status='pending' AND payload->>'item_id'=$1",
    )
    .bind(id.to_string())
    .fetch_all(&mut *tx)
    .await
    .unwrap();
    assert_eq!(jobs.len(), 1);
    tx.commit().await.unwrap();
    indexing::tick(pool, None, &CancellationToken::new(), Some(jobs[0]))
        .await
        .unwrap();
    let locators: Vec<Value> = sqlx::query_scalar(
        "SELECT c.locator FROM public.memory_embedding_chunks c JOIN public.memory_items m ON m.id=c.item_id
         WHERE m.id=$1 AND m.node_kind='document' AND m.content='' AND m.resource_id=''
         AND m.content_hash=encode(sha256(convert_to('','UTF8')),'hex') ORDER BY c.chunk_index",
    )
    .bind(id)
    .fetch_all(pool)
    .await
    .unwrap();
    assert_eq!(locators.len(), 2);
    assert_eq!(locators[0]["section_path"], json!(["Port"]));
    assert_eq!(
        locators[1],
        json!({"content_source":"memory","block_start":null,"block_end":null,
          "section_path":[],"source_revision":null})
    );
    let search = || {
        client
            .post(endpoint)
            .bearer_auth(token)
            .json(&json!({
                "agent_id":agent,"query":"maritime phrase","node_kinds":["document"],"hybrid":true
            }))
            .send()
    };
    let page: Value = search()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(page["total"], 1, "{page}");
    assert_eq!(page["hits"][0]["item"]["id"], json!(id));
    assert_eq!(page["hits"][0]["excerpt"], "Une synthèse");
    sqlx::query("UPDATE public.share_configs SET deleted_at=now() WHERE id=$1")
        .bind(share)
        .execute(pool)
        .await
        .unwrap();
    let denied: Value = search()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(denied["total"], 0);
    sqlx::query("UPDATE public.documents SET revision=revision+1 WHERE id=$1")
        .bind(id)
        .execute(pool)
        .await
        .unwrap();
    sqlx::query("UPDATE public.share_configs SET deleted_at=NULL WHERE id=$1")
        .bind(share)
        .execute(pool)
        .await
        .unwrap();
    let stale: Value = search()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(stale["total"], 0);
    // Missing a notice (for example during overflow) leaves this document
    // stale until its repair page. An unrelated hint must not repair it.
    let mut repair = pool.begin().await.unwrap();
    refresh(&mut repair, Scope::Targets(&[Uuid::new_v4()]))
        .await
        .unwrap();
    assert!(!fact_target(&mut repair, id, false).await.unwrap());
    let previous = id.as_u128().checked_sub(1).map(Uuid::from_u128);
    refresh(&mut repair, Scope::Page(previous)).await.unwrap();
    assert!(fact_target(&mut repair, id, false).await.unwrap());
    repair.rollback().await.unwrap();

    // The same HTML and summary at a newer revision can reuse the index
    // only after the canonical source has been observed again.
    let mut tx = pool.begin().await.unwrap();
    refresh(&mut tx, Scope::Targets(&[id]))
        .await
        .unwrap();
    assert_eq!(
        sqlx::query_scalar::<_, i64>(
            "SELECT count(*) FROM public.memory_automation_jobs
             WHERE kind='semantic_index' AND payload->>'item_id'=$1",
        )
        .bind(id.to_string())
        .fetch_one(&mut *tx)
        .await
        .unwrap(),
        1,
        "revision-only refresh must not enqueue a second embedding"
    );
    // Reproduce retirement by forget_document_reference. Neither a stale
    // notification nor an explicit deletion may reactivate a projection.
    for sql in [
        "DELETE FROM public.memory_embedding_chunks WHERE item_id=$1",
        "DELETE FROM public.memory_embedding_manifests WHERE item_id=$1",
        "UPDATE public.memory_items SET deleted_at=now(),semantic_fingerprint='',search_text='' WHERE id=$1",
        "UPDATE public.documents SET deleted_at=now() WHERE id=$1",
    ] {
        sqlx::query(sql).bind(id).execute(&mut *tx).await.unwrap();
    }
    refresh(&mut tx, Scope::Targets(&[id]))
        .await
        .unwrap();
    assert!(
        sqlx::query_scalar::<_, bool>(
            "SELECT deleted_at IS NOT NULL FROM public.memory_items WHERE id=$1"
        )
        .bind(id)
        .fetch_one(&mut *tx)
        .await
        .unwrap()
    );
    sqlx::query("UPDATE public.documents SET deleted_at=NULL WHERE id=$1")
        .bind(id)
        .execute(&mut *tx)
        .await
        .unwrap();
    for change in [
        "UPDATE public.memory_items m SET deleted_by=(SELECT user_id FROM public.agents WHERE id=m.owner_agent_id) WHERE m.id=$1",
        "UPDATE public.memory_items SET deleted_by=NULL,old_at=now(),old_reason='retention' WHERE id=$1",
        "UPDATE public.memory_items SET old_at=NULL,old_reason=NULL,search_text='Retained snapshot' WHERE id=$1",
    ] {
        sqlx::query(change)
            .bind(id)
            .execute(&mut *tx)
            .await
            .unwrap();
        refresh(&mut tx, Scope::Targets(&[id]))
            .await
            .unwrap();
        assert!(
            sqlx::query_scalar::<_, bool>(
                "SELECT deleted_at IS NOT NULL FROM public.memory_items WHERE id=$1"
            )
            .bind(id)
            .fetch_one(&mut *tx)
            .await
            .unwrap()
        );
    }
    sqlx::query("UPDATE public.memory_items SET search_text='' WHERE id=$1")
        .bind(id)
        .execute(&mut *tx)
        .await
        .unwrap();
    for _ in 0..2 {
        refresh(&mut tx, Scope::Targets(&[id]))
            .await
            .unwrap();
    }
    let pending: Vec<Uuid> = sqlx::query_scalar(
        "SELECT id FROM public.memory_automation_jobs WHERE kind='semantic_index'
         AND status='pending' AND payload->>'item_id'=$1",
    )
    .bind(id.to_string())
    .fetch_all(&mut *tx)
    .await
    .unwrap();
    assert_eq!(pending.len(), 1);
    tx.commit().await.unwrap();
    indexing::tick(pool, None, &CancellationToken::new(), Some(pending[0]))
        .await
        .unwrap();
    let restored: Value = search()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(restored["total"], 1, "{restored}");
    assert_eq!(restored["hits"][0]["item"]["id"], json!(id));
    assert_eq!(restored["hits"][0]["excerpt"], "Une synthèse");
    (id, share)
}
