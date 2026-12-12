use super::*;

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
        indexing::documents::refresh(&mut tx, Some(id), None)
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
    // The same HTML and summary at a newer revision can reuse the index
    // only after the canonical source has been observed again.
    let mut tx = pool.begin().await.unwrap();
    indexing::documents::refresh(&mut tx, Some(id), None)
        .await
        .unwrap();
    tx.commit().await.unwrap();
    (id, share)
}
