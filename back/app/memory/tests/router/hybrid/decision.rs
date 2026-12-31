use super::*;
use crate::app::inference::{store::InferenceStore, worker};

// Keep each queued evaluation deterministic without claiming unrelated jobs.
pub(super) async fn exercise<F: Future<Output = reqwest::Result<reqwest::Response>> + Send + 'static>(
    pool: &PgPool,
    agent: i32,
    role: i32,
    create: impl Fn(&str) -> F,
    fixture: &Fixture,
    item: Uuid,
    document: (Uuid, Uuid),
    (contact, topic): (Uuid, Uuid),
) {
    let tag = Uuid::new_v4().simple().to_string();
    let profile:i32=sqlx::query_scalar(
            r#"WITH fixture AS (
                INSERT INTO public.llm_providers(name,catalog_code,provider_type,base_url,api_key)
                SELECT $1,'openrouter','openai_compatible',p.base_url,'memory-synthetic'
                FROM public.params v JOIN public.llm_profiles f ON f.id::text=v.value
                JOIN public.llms m ON m.id=f.vector_llm_id JOIN public.llm_providers p ON p.id=m.llm_provider_id
                WHERE v.name='llm_profile_id' RETURNING id
            ), specialized AS (
                INSERT INTO public.llms(llm_provider_id,code,llm_name,label,primary_capability,service_capabilities)
                SELECT id,$1||'-choice','memory-choice','Choice','decision','["decision"]' FROM fixture RETURNING id
            ), companion AS (
                INSERT INTO public.llms(llm_provider_id,code,llm_name,label)
                SELECT id,$1||'-text','memory-text','Text' FROM fixture RETURNING id
            )
            INSERT INTO public.llm_profiles(code,label,created_at,updated_at,decision_llm_id,text_ultra_low_llm_id)
            SELECT $1,'Memory choice',now(),now(),specialized.id,companion.id FROM specialized,companion RETURNING id"#
        ).bind(&tag).fetch_one(pool).await.unwrap();
    sqlx::query("UPDATE public.agents SET profile_id=$1 WHERE id=$2")
        .bind(profile)
        .bind(agent)
        .execute(pool)
        .await
        .unwrap();
    for (body, merged, revoke) in [
        ("<p>Observation validée</p>", true, false),
        ("<p>Observation à vérifier</p>", false, false),
        ("<p>Observation validée</p>", false, true),
        ("<p>La synthèse</p>", true, false),
        ("<p>La synthèse</p>", false, true),
        ("<p>Contact connu</p>", true, false),
        ("<p>Une étoile</p>", true, false),
    ] {
        let is_document = body == "<p>La synthèse</p>";
        let target = if is_document {
            document.0
        } else if body == "<p>Contact connu</p>" {
            contact
        } else if body == "<p>Une étoile</p>" {
            topic
        } else {
            item
        };
        let pending = tokio::spawn(create(body));
        let id = timeout(Duration::from_secs(5), async {
            loop {
                if let Some(id) = sqlx::query_scalar::<_, Uuid>(
                    "SELECT id FROM public.llm_inferences WHERE status='queued'
                        AND request->>'purpose'='memory.duplicate_decision' AND request->>'agent_id'=$1",
                )
                .bind(agent.to_string())
                .fetch_optional(pool)
                .await
                .unwrap()
                {
                    break id;
                }
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
        })
        .await
        .unwrap();
        let store = InferenceStore::new(pool.clone());
        if revoke && is_document {
            sqlx::query("UPDATE public.share_configs SET deleted_at=now() WHERE id=$1")
                .bind(document.1)
                .execute(pool)
                .await
                .unwrap();
        } else if revoke {
            sqlx::query("DELETE FROM public.role_privileges WHERE role_id=$1")
                .bind(role)
                .execute(pool)
                .await
                .unwrap();
        }
        worker::execute(id, &store, pool, None, &CancellationToken::new())
            .await
            .unwrap();
        let response = pending.await.unwrap().unwrap();
        let status = response.status();
        if revoke {
            let count: i64 =
                sqlx::query_scalar("SELECT count(*) FROM public.llm_calls WHERE agent_run_id=$1")
                    .bind(id)
                    .fetch_one(pool)
                    .await
                    .unwrap();
            assert_eq!(count, 0);
            if is_document {
                // An unavailable comparison must not discard an independently writable note.
                let saved: Value = response.json().await.unwrap();
                assert_eq!(status, StatusCode::CREATED, "{saved}");
                assert_ne!(saved["id"], json!(target));
                assert_eq!(saved["node_kind"], "memory");
                let private: bool = sqlx::query_scalar(
                    "SELECT EXISTS(SELECT FROM public.memory_items
                     WHERE id=$1 AND owner_agent_id=$2 AND content=$3 AND owner_user_id IS NULL
                     AND deleted_at IS NULL AND NOT source_managed AND node_kind='memory')
                     AND NOT EXISTS(SELECT FROM public.document_sources WHERE document_id=$4)
                     AND NOT EXISTS(SELECT FROM public.memory_sources WHERE item_id=$4)",
                )
                .bind(serde_json::from_value::<Uuid>(saved["id"].clone()).unwrap())
                .bind(agent)
                .bind(body)
                .bind(target)
                .fetch_one(pool)
                .await
                .unwrap();
                assert!(private);
                continue;
            }
            assert_eq!(status, StatusCode::FORBIDDEN);
            sqlx::query(
                "INSERT INTO public.role_privileges(role_id,privilege_id)
                    SELECT $1,id FROM public.privileges WHERE code='MEMORY_EDIT'",
            )
            .bind(role)
            .execute(pool)
            .await
            .unwrap();
            continue;
        }
        let result: Value = response.json().await.unwrap();
        assert_eq!(status, StatusCode::CREATED, "{result}");
        assert_eq!(result["id"] == json!(target), merged);
        if merged {
            assert_eq!(result["revision"], if is_document { json!(2) } else { json!(1) });
            if is_document {
                assert_eq!(result["node_kind"], "document");
                let unchanged:bool=sqlx::query_scalar(
                    "SELECT NOT EXISTS(SELECT FROM public.memory_sources WHERE item_id=$1)
                        AND NOT EXISTS(SELECT FROM public.document_sources WHERE document_id=$1)
                        AND EXISTS(SELECT FROM public.memory_candidates WHERE target_item_id=$1 AND agent_id=$2
                            AND metadata->'result_source_backed'='true'::jsonb)"
                ).bind(target).bind(agent).fetch_one(pool).await.unwrap();
                assert!(unchanged);
            } else if target == topic {
                assert_eq!(result["managed_source_kind"], "topic");
                assert_eq!(result["access"]["can_write"], false);
                let private: bool = sqlx::query_scalar(
                    "SELECT EXISTS(SELECT FROM public.memory_candidates r
                         WHERE r.target_item_id=$1 AND r.agent_id=$2 AND r.content=$3
                           AND r.metadata->'result_source_backed'='true'::jsonb)
                      AND (SELECT count(*)=1 AND bool_and(source_kind='topic')
                           FROM public.memory_sources WHERE item_id=$1)"
                ).bind(topic).bind(agent).bind(body).fetch_one(pool).await.unwrap();
                assert!(private);
            } else {
                if target == contact {
                    assert_eq!(result["managed_source_kind"], "messenger_contact");
                    assert_eq!(result["access"]["can_write"], false);
                    let intact:bool=sqlx::query_scalar(
                        "SELECT EXISTS(SELECT FROM public.memory_items m JOIN public.memory_candidates receipt
                         ON receipt.target_item_id=m.id AND receipt.agent_id=m.owner_agent_id
                         WHERE m.id=$1 AND m.owner_agent_id=$2 AND m.content IS NULL
                           AND receipt.metadata->'result_source_backed'='true'::jsonb)"
                    ).bind(contact).bind(agent).fetch_one(pool).await.unwrap();
                    assert!(intact);
                }
                let linked: bool = sqlx::query_scalar(
                    "SELECT EXISTS(SELECT FROM public.memory_sources s
                         JOIN public.memory_items m ON m.id=s.item_id AND m.content_hash=s.content_hash
                         WHERE m.id=$1 AND s.metadata->>'deduplication_decision'='merge'
                           AND s.excerpt=$2)",
                )
                .bind(target)
                .bind(body)
                .fetch_one(pool)
                .await
                .unwrap();
                assert!(linked);
            }
            let count: i64 = sqlx::query_scalar(
                "SELECT count(*) FROM public.memory_candidates WHERE target_item_id=$1
                     AND status='merged' AND metadata->>'deduplication_decision'='merge'
                     AND metadata#>>'{deduplication_inference,answers,duplicate,choice}'='merge'",
            )
            .bind(target)
            .fetch_one(pool)
            .await
            .unwrap();
            assert_eq!(count, 1);
        }
    }
    assert_eq!(fixture.decisions.load(Ordering::SeqCst), 5);
}
