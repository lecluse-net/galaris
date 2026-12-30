use super::*;
use crate::app::memory::{
    contact_projection::{ContactProjection, sync_contact_projection},
    topic_projection::{TopicProjection, sync_topic_projection},
};

pub(super) async fn exercise(pool: &PgPool, agent: i32) -> (Uuid, Uuid) {
    let mut tx = pool.begin().await.unwrap();
    let author: i32 = sqlx::query_scalar("SELECT user_id FROM public.agents WHERE id=$1")
        .bind(agent)
        .fetch_one(&mut *tx)
        .await
        .unwrap();
    let topic = Uuid::new_v4();
    sqlx::query("INSERT INTO public.topics(id,title,description,created_by) VALUES($1,'Astronomie','Une **étoile**',$2)")
        .bind(topic).bind(author).execute(&mut *tx).await.unwrap();
    let projection = sync_topic_projection(
        &mut tx,
        TopicProjection {
            author,
            topic,
            current: None,
            title: "Astronomie",
            html: "<h1>Astronomie</h1><p>Une <strong>étoile</strong></p>",
            search_text: "Astronomie\nUne étoile",
            keywords: &[],
            language: "fr",
        },
    )
    .await
    .ok()
    .unwrap();
    sqlx::query("UPDATE public.topics SET memory_item_id=$2 WHERE id=$1")
        .bind(topic)
        .bind(projection)
        .execute(&mut *tx)
        .await
        .unwrap();
    let contact = Uuid::new_v4();
    sync_contact_projection(
        &mut tx,
        ContactProjection {
            user: Some(author),
            agent,
            id: contact,
            source_ref: &format!("address-book:{}", contact.simple()),
            title: "Contact synthétique".into(),
            metadata: json!({"projection_version":1,"source_kind":"messenger_contact"}),
            html: "<p>Contact</p><p>synthétique</p>".into(),
            keywords: Vec::new(),
        },
        true,
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();
    for (item, expected, locator) in [
        (contact, "Contact synthétique", json!({})),
        (
            projection,
            "Astronomie\nUne étoile",
            json!({"block_start":0,"block_end":2,"section_path":["Astronomie"],
            "content_source":"document","source_revision":null}),
        ),
    ] {
        let job: Uuid = sqlx::query_scalar(
            "SELECT id FROM public.memory_automation_jobs WHERE kind='semantic_index'
            AND status='pending' AND payload->>'item_id'=$1",
        )
        .bind(item.to_string())
        .fetch_one(pool)
        .await
        .unwrap();
        indexing::tick(pool, None, &CancellationToken::new(), Some(job))
            .await
            .unwrap();
        let data:(String,Value)=sqlx::query_as(
            "SELECT c.text,c.locator FROM public.memory_embedding_chunks c
             JOIN public.memory_embedding_manifests m ON m.item_id=c.item_id AND m.source_fingerprint=c.source_fingerprint
             JOIN public.memory_automation_jobs j ON j.id=$2 AND j.status='success'
             WHERE c.item_id=$1 AND c.chunk_index=0 AND m.chunk_count=1"
        ).bind(item).bind(job).fetch_one(pool).await.unwrap();
        assert_eq!(data, (expected.to_owned(), locator));
    }
    // Exercise periodic repair inside a rollback-only transaction so it
    // cannot queue work for other tests sharing the disposable installation.
    let mut tx = pool.begin().await.unwrap();
    let key: String = sqlx::query_scalar(
        "SELECT model_key FROM public.memory_embedding_manifests WHERE item_id=$1",
    )
    .bind(contact)
    .fetch_one(&mut *tx)
    .await
    .unwrap();
    let after = contact.as_u128().checked_sub(1).map(Uuid::from_u128);
    indexing::repair::page(&mut tx, after, &key).await.unwrap();
    let current: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM public.memory_automation_jobs
        WHERE kind='semantic_index' AND status='pending' AND payload->>'item_id'=$1",
    )
    .bind(contact.to_string())
    .fetch_one(&mut *tx)
    .await
    .unwrap();
    assert_eq!(current, 0);
    // The operator's --all overrides completeness, but never takes over a
    // running job. Roll it back before testing normal background repair.
    let mut forced = sqlx::Acquire::begin(&mut tx).await.unwrap();
    for running in [false, true] {
        indexing::repair::repair_page(
            &mut forced,
            after,
            &key,
            true,
            false,
            &mut Default::default(),
        )
        .await
        .unwrap();
        let status:String=sqlx::query_scalar("SELECT status FROM public.memory_automation_jobs
            WHERE kind='semantic_index' AND payload->>'item_id'=$1 AND payload->'force'='true'::jsonb")
            .bind(contact.to_string()).fetch_one(&mut *forced).await.unwrap();
        assert_eq!(status, if running { "running" } else { "pending" });
        sqlx::query("UPDATE public.memory_automation_jobs SET status='running',locked_at=now()
            WHERE kind='semantic_index' AND payload->>'item_id'=$1 AND payload->'force'='true'::jsonb")
            .bind(contact.to_string()).execute(&mut *forced).await.unwrap();
    }
    forced.rollback().await.unwrap();
    sqlx::query("DELETE FROM public.memory_embedding_chunks WHERE item_id=$1")
        .bind(contact)
        .execute(&mut *tx)
        .await
        .unwrap();
    sqlx::query("UPDATE public.memory_items SET semantic_fingerprint='' WHERE id=$1")
        .bind(contact)
        .execute(&mut *tx)
        .await
        .unwrap();
    for _ in 0..2 {
        indexing::repair::page(&mut tx, after, &key).await.unwrap();
    }
    let repaired: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM public.memory_automation_jobs j
        JOIN public.memory_items m ON m.id::text=j.payload->>'item_id'
        JOIN public.memory_embedding_manifests manifest ON manifest.item_id=m.id
        WHERE j.kind='semantic_index' AND j.status='pending' AND j.payload->>'model_key'=$1
          AND m.id=$2 AND m.semantic_fingerprint=manifest.source_fingerprint",
    )
    .bind(&key)
    .bind(contact)
    .fetch_one(&mut *tx)
    .await
    .unwrap();
    assert_eq!(repaired, 1);
    sqlx::query(
        "UPDATE public.memory_automation_jobs SET available_at=now()+interval '1 hour',attempts=2
        WHERE kind='semantic_index' AND status='pending' AND payload->>'item_id'=$1",
    )
    .bind(contact.to_string())
    .execute(&mut *tx)
    .await
    .unwrap();
    indexing::repair::page(&mut tx, after, "replacement-model")
        .await
        .unwrap();
    let waiting:(i64,i64)=sqlx::query_as("SELECT count(*),count(*) FILTER(WHERE attempts=2 AND available_at>now())
        FROM public.memory_automation_jobs WHERE kind='semantic_index' AND status='pending' AND payload->>'item_id'=$1")
        .bind(contact.to_string()).fetch_one(&mut *tx).await.unwrap();
    assert_eq!(waiting, (1, 1));
    tx.rollback().await.unwrap();
    (contact, projection)
}

pub(super) async fn topic_ranking(
    pool: &PgPool,
    agent: i32,
    client: &reqwest::Client,
    endpoint: &str,
    token: &str,
    projection: Uuid,
) {
    // Both admitted items are equally distant from the request. The public
    // Topic matches the query exactly, but is never itself a recall result.
    let search = || async {
        let result: Value = client.post(endpoint).bearer_auth(token)
            .json(&json!({"agent_id":agent,"query":"Une étoile","node_kinds":["memory"],"hybrid":true}))
            .send().await.unwrap().error_for_status().unwrap().json().await.unwrap();
        assert_eq!(result["total"], 2, "{result}");
        result["hits"]
            .as_array()
            .unwrap()
            .iter()
            .map(|hit| serde_json::from_value::<Uuid>(hit["item"]["id"].clone()).unwrap())
            .collect::<Vec<_>>()
    };
    let before = search().await;
    assert!(!before.contains(&projection));
    let link: Uuid = sqlx::query_scalar(
        "INSERT INTO public.memory_links(id,source_item_id,target_item_id,relation_type,suggested)
         VALUES(gen_random_uuid(),$1,$2,'topic_contains',false) RETURNING id",
    )
    .bind(projection)
    .bind(before[1])
    .fetch_one(pool)
    .await
    .unwrap();
    assert_eq!(search().await, [before[1], before[0]]);
    sqlx::query("UPDATE public.memory_links SET deleted_at=now() WHERE id=$1")
        .bind(link)
        .execute(pool)
        .await
        .unwrap();
    assert_eq!(search().await, before);
}
