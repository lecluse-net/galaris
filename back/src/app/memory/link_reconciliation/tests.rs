use super::*;
use crate::app::memory::graph_roots::tests::fixture;
use axum::http::StatusCode;
use serde_json::json;

#[tokio::test]
#[ignore = "requires exclusive disposable PostgreSQL for global Memory reconciliation"]
async fn postgres_memory_link_reconciliation_http_preserves_manual_edges_and_converges()
-> Result<(), Box<dyn std::error::Error>> {
    let f = fixture().await?;
    let endpoint = f.url.replace("/graph", "/link-reconciliation");
    let reconcile = || f.client.post(&endpoint).bearer_auth(&f.token).send();
    let grant = |code: &'static str| {
        sqlx::query(
            "INSERT INTO public.role_privileges(role_id,privilege_id)
        SELECT $1,id FROM public.privileges WHERE code=$2",
        )
        .bind(f.role)
        .bind(code)
        .execute(&f.pool)
    };
    assert_eq!(
        f.client.post(&endpoint).send().await?.status(),
        StatusCode::UNAUTHORIZED
    );
    grant("MEMORY_ADMIN").await?;
    assert_eq!(reconcile().await?.status(), StatusCode::FORBIDDEN);
    grant("AGENT_MANAGE_ALL").await?;
    let [topic, contact, item, old] = std::array::from_fn(|_| Uuid::new_v4());
    let mut tx = f.pool.begin().await?;
    sqlx::query(
        "INSERT INTO public.memory_items(id,owner_agent_id,resource_id,content_hash)
         SELECT id,$1,id::text,repeat('0',64) FROM unnest($2::uuid[]) AS id",
    )
    .bind(f.peer)
    .bind(&[topic, contact, item, old][..])
    .execute(&mut *tx)
    .await?;
    let work:Uuid=sqlx::query_scalar(
        "WITH topic AS (
           INSERT INTO public.topics(id,title,memory_item_id)
           VALUES(gen_random_uuid(),'Synthetic',$1) RETURNING id
         ), work AS (
           INSERT INTO public.work(id,label,ai,cost,agent_id,topic_id,contact_memory_item_id)
           SELECT gen_random_uuid(),'Synthetic',true,0,$2,id,$3 FROM topic RETURNING id
         )
         INSERT INTO public.memory_sources(id,item_id,source_kind,source_ref,work_id)
         SELECT gen_random_uuid(),$4,'work','work:'||work.id::text,work.id FROM work RETURNING work_id"
    ).bind(topic).bind(f.peer).bind(contact).bind(item).fetch_one(&mut *tx).await?;
    sqlx::query(
        "INSERT INTO public.memory_links(id,source_item_id,target_item_id,relation_type,projection_key,projection_version,confidence)
         VALUES(gen_random_uuid(),$1,$3,'topic_contains',NULL,NULL,0.2),
               (gen_random_uuid(),$2,$3,'contact_contains','memory.contact_membership',2,0.3),
               (gen_random_uuid(),$4,$3,'topic_contains','memory.topic_membership',1,1),
               (gen_random_uuid(),$4,$3,'related_to','other.system',1,1),
               (gen_random_uuid(),$4,$3,'proposal','memory.topic_maintenance',1,1)"
    ).bind(topic).bind(contact).bind(item).bind(old).execute(&mut *tx).await?;
    tx.commit().await?;
    let mut tx = f.pool.begin().await?;
    let result = scoped(&mut tx, None, None, Some(old), false).await?;
    assert_eq!(result.scope_item_id, Some(old));
    assert!(!result.suggestions_available);
    assert_eq!(result.sources_scanned, 0);
    assert!(sqlx::query_scalar::<_,bool>(
        "SELECT NOT EXISTS(SELECT FROM public.memory_links WHERE source_item_id=$1 AND projection_key='memory.topic_membership')
          AND EXISTS(SELECT FROM public.memory_links WHERE source_item_id=$1 AND projection_key='memory.topic_maintenance')
          AND EXISTS(SELECT FROM public.memory_links WHERE source_item_id=$2 AND projection_version=2)"
    ).bind(old).bind(contact).fetch_one(&mut *tx).await?);
    tx.rollback().await?;
    let missing = crate::app::memory::rebuild(
        &f.pool,
        None,
        &[
            "rebuild-memory-links".to_owned(),
            format!("--item-id={}", Uuid::new_v4()),
        ],
    )
    .await;
    assert!(missing.is_err());
    let (a, b) = tokio::join!(reconcile(), reconcile());
    let a = a?.error_for_status()?.json::<Value>().await?;
    let b = b?.error_for_status()?.json::<Value>().await?;
    for result in [&a, &b] {
        assert!(result["scope_item_id"].is_null());
        assert!(result["manual_conflicts"].as_i64().unwrap() >= 1);
        assert!(result["sources_scanned"].as_i64().unwrap() >= 1);
        assert_eq!(
            result["desired"].as_i64().unwrap(),
            ["created", "updated", "unchanged", "manual_conflicts"]
                .iter()
                .map(|&field| result[field].as_i64().unwrap())
                .sum::<i64>()
        );
    }
    for field in [
        "created",
        "updated",
        "removed",
        "contact_memberships_created",
        "topic_contact_memberships_created",
    ] {
        assert!(
            a[field].as_i64().unwrap() + b[field].as_i64().unwrap() >= 1,
            "{field}: {a} / {b}"
        );
        assert!(a[field] == 0 || b[field] == 0);
    }
    let valid:bool=sqlx::query_scalar(
        "SELECT EXISTS(SELECT FROM public.memory_links WHERE source_item_id=$1 AND target_item_id=$3
                    AND projection_key IS NULL AND confidence=0.2)
          AND EXISTS(SELECT FROM public.memory_links WHERE source_item_id=$1 AND target_item_id=$2
                    AND relation_type='topic_involves_contact')
          AND EXISTS(SELECT FROM public.memory_links WHERE source_item_id=$2 AND target_item_id=$3
                    AND projection_key='memory.contact_membership' AND projection_version=1 AND confidence=1
                    AND metadata->>'projection_kind'='contact')
          AND NOT EXISTS(SELECT FROM public.memory_links WHERE source_item_id=$4 AND target_item_id=$3
                    AND projection_key='memory.topic_membership')
          AND EXISTS(SELECT FROM public.memory_links WHERE source_item_id=$4 AND target_item_id=$3
                    AND projection_key='other.system')"
    ).bind(topic).bind(contact).bind(item).bind(old).fetch_one(&f.pool).await?;
    assert!(valid);
    if b["suggestions_available"] == false {
        assert!(sqlx::query_scalar::<_,bool>(
            "SELECT EXISTS(SELECT FROM public.memory_links WHERE source_item_id=$1 AND target_item_id=$2
                AND projection_key='memory.topic_maintenance')"
        ).bind(old).bind(item).fetch_one(&f.pool).await?);
    }
    sqlx::query("UPDATE public.work SET topic_id=NULL,contact_memory_item_id=NULL WHERE id=$1")
        .bind(work)
        .execute(&f.pool)
        .await?;
    let cleared = reconcile()
        .await?
        .error_for_status()?
        .json::<Value>()
        .await?;
    assert!(cleared["removed"].as_i64().unwrap() >= 2);
    assert!(cleared["incomplete_sources"].as_i64().unwrap() >= 1);
    assert_eq!(sqlx::query_scalar::<_,i64>(
        "SELECT count(*) FROM public.memory_links WHERE source_item_id=$1 AND target_item_id=$2 AND projection_key IS NULL"
    ).bind(topic).bind(item).fetch_one(&f.pool).await?,1);

    // Vector evidence can be unavailable on this database. Exercise the
    // publishing path with synthetic computed suggestions inside a rollback.
    let mut tx = f.pool.begin().await?;
    let mut counts = Counts::default();
    // Alternate Python and Rust cosine rounding, then change real evidence.
    for (confidence, sample, expected) in [
        (0.6231640871341195, true, (1, 0, 0)),
        (0.6231640871341197, true, (1, 1, 0)),
        (0.6231640871341197, false, (1, 1, 1)),
        (0.624, false, (1, 1, 2)),
    ] {
        let suggestion = Suggestion {
            source_item_id: topic,
            target_item_id: item,
            relation_type: "topic_candidate".into(),
            confidence,
            metadata: json!({"sample":sample}),
        };
        write_links(
            &mut tx,
            f.user,
            &mut counts,
            Family::Suggestions(std::slice::from_ref(&suggestion)),
        )
        .await?;
        assert_eq!((counts.created, counts.unchanged, counts.updated), expected);
    }
    write_links(&mut tx, f.user, &mut counts, Family::Suggestions(&[])).await?;
    assert!(!sqlx::query_scalar::<_,bool>(
        "SELECT EXISTS(SELECT FROM public.memory_links WHERE source_item_id=$1 AND target_item_id=$2
            AND projection_key='memory.topic_maintenance')"
    ).bind(topic).bind(item).fetch_one(&mut *tx).await?);
    tx.rollback().await?;
    sqlx::query(
        "DELETE FROM public.role_privileges WHERE role_id=$1 AND privilege_id IN
        (SELECT id FROM public.privileges WHERE code='MEMORY_ADMIN')",
    )
    .bind(f.role)
    .execute(&f.pool)
    .await?;
    assert_eq!(reconcile().await?.status(), StatusCode::FORBIDDEN);
    f.server.abort();
    Ok(())
}
