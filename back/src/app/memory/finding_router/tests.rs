use super::*;
use crate::app::memory::graph_roots::tests::fixture;
use serde_json::{Value, json};

#[tokio::test]
#[ignore = "requires the synchronized disposable Rust integration database"]
async fn postgres_memory_finding_dismissal_preserves_scope_and_resolution()
-> Result<(), Box<dyn std::error::Error>> {
    let f = fixture().await?;
    let endpoint = format!("{}/findings", f.url.trim_end_matches("/graph"));
    let dismiss = |id: Uuid| {
        f.client
            .post(format!("{endpoint}/{id}/dismiss"))
            .bearer_auth(&f.token)
            .send()
    };
    let mut db = f.pool.begin().await?;
    let (own, other, foreign) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
    for (id, agent) in [(own, f.agent), (other, f.agent), (foreign, f.peer)] {
        sqlx::query(
            "INSERT INTO public.memory_items
                (id,owner_agent_id,resource_id,revision,title,content_hash,search_text)
             VALUES($1,$2,$1::uuid::text,1,'Fixture',repeat('0',64),'Observation')",
        )
        .bind(id)
        .bind(agent)
        .execute(&mut *db)
        .await?;
    }
    let (pair, mixed, outside) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
    for (id, primary, related) in [
        (pair, own, Some(other)),
        (mixed, own, Some(foreign)),
        (outside, foreign, None),
    ] {
        sqlx::query(
            "INSERT INTO public.memory_findings
                (id,kind,primary_item_id,primary_revision,related_item_id,related_revision,
                 proposed_action,score,threshold,fingerprint,details)
             VALUES($1,$2,$3,1,$4,$5,$6,0.98,0.9,$1::uuid::text,'{\"source\":\"fixture\"}')",
        )
        .bind(id)
        .bind(if related.is_some() {
            "duplicate"
        } else {
            "aging"
        })
        .bind(primary)
        .bind(related)
        .bind(related.map(|_| 1_i32))
        .bind(if related.is_some() {
            "merge_keep_oldest"
        } else {
            "mark_old"
        })
        .execute(&mut *db)
        .await?;
    }
    db.commit().await?;
    assert_eq!(dismiss(pair).await?.status(), StatusCode::FORBIDDEN);
    let grant = |code: &'static str| {
        sqlx::query(
            "INSERT INTO public.role_privileges(role_id,privilege_id)
             SELECT $1,id FROM public.privileges WHERE code=$2",
        )
        .bind(f.role)
        .bind(code)
        .execute(&f.pool)
    };
    grant("MEMORY_EDIT").await?;
    for id in [Uuid::new_v4(), mixed, outside] {
        assert_eq!(dismiss(id).await?.status(), StatusCode::NOT_FOUND);
    }
    let (first, second) = tokio::try_join!(dismiss(pair), dismiss(pair))?;
    let (success, conflict) = if first.status() == StatusCode::OK {
        (first, second)
    } else {
        (second, first)
    };
    assert_eq!(conflict.status(), StatusCode::CONFLICT);
    let response: Value = success.error_for_status()?.json().await?;
    assert_eq!(response["status"], "dismissed");
    assert_eq!(response["details"], json!({"source":"fixture"}));
    assert_eq!(response["related_item_id"], json!(other));
    assert!(response["resolved_at"].is_string());
    assert!(response.get("resolved_by").is_none());
    assert!(response.get("fingerprint").is_none());
    assert_eq!(dismiss(pair).await?.status(), StatusCode::CONFLICT);
    let listed: Value = f
        .client
        .get(format!(
            "{endpoint}?agent_id={}&finding_status=dismissed",
            f.agent
        ))
        .bearer_auth(&f.token)
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    assert_eq!(listed, json!([response]));
    let resolver: i32 =
        sqlx::query_scalar("SELECT resolved_by FROM public.memory_findings WHERE id=$1")
            .bind(pair)
            .fetch_one(&f.pool)
            .await?;
    assert_eq!(resolver, f.user);

    sqlx::query("DELETE FROM public.role_privileges WHERE role_id=$1")
        .bind(f.role)
        .execute(&f.pool)
        .await?;
    grant("MEMORY_ADMIN").await?;
    assert_eq!(dismiss(outside).await?.status(), StatusCode::NOT_FOUND);
    grant("AGENT_MANAGE_ALL").await?;
    assert_eq!(dismiss(outside).await?.status(), StatusCode::OK);
    f.server.abort();
    Ok(())
}

type Error = Box<dyn std::error::Error>;

async fn note(db: &mut sqlx::PgConnection, agent: i32) -> Result<Uuid, sqlx::Error> {
    sqlx::query_scalar(
        "INSERT INTO public.memory_items(id,owner_agent_id,resource_id,content,
        content_hash,title,search_text,access_count)
        VALUES(gen_random_uuid(),$1,gen_random_uuid()::text,'Example',repeat('0',64),
            'Fixture','Workshop welcomes beginners',2) RETURNING id",
    )
    .bind(agent)
    .fetch_one(db)
    .await
}

async fn decision(
    db: &mut sqlx::PgConnection,
    primary: Uuid,
    related: Option<Uuid>,
) -> Result<Uuid, sqlx::Error> {
    sqlx::query_scalar(
        "INSERT INTO public.memory_findings(id,kind,primary_item_id,
        primary_revision,related_item_id,related_revision,proposed_action,threshold,fingerprint)
        VALUES(gen_random_uuid(),$1,$2,1,$3,$4,$5,$6,gen_random_uuid()::text) RETURNING id",
    )
    .bind(if related.is_some() {
        "duplicate"
    } else {
        "aging"
    })
    .bind(primary)
    .bind(related)
    .bind(related.map(|_| 1_i32))
    .bind(if related.is_some() {
        "merge_keep_oldest"
    } else {
        "mark_old"
    })
    .bind(if related.is_some() { 0.9 } else { 45.0 })
    .fetch_one(db)
    .await
}

#[tokio::test]
#[ignore = "requires the synchronized disposable Rust integration database"]
async fn postgres_memory_finding_apply_rechecks_ownership_revisions_and_pending_status()
-> Result<(), Error> {
    let f = fixture().await?;
    let endpoint = f.url.trim_end_matches("/graph");
    let apply = |id: Uuid, body: Value| {
        f.client
            .post(format!("{endpoint}/findings/{id}/apply"))
            .bearer_auth(&f.token)
            .json(&body)
            .send()
    };
    let mut tx = f.pool.begin().await?;
    let own = note(&mut tx, f.agent).await?;
    let peer = note(&mut tx, f.peer).await?;
    let changed = note(&mut tx, f.agent).await?;
    let outside = decision(&mut tx, peer, None).await?;
    let mixed = decision(&mut tx, own, Some(peer)).await?;
    let stale = decision(&mut tx, own, Some(changed)).await?;
    let aging = decision(&mut tx, own, None).await?;
    sqlx::query("UPDATE memory_items SET revision=revision+1 WHERE id=$1")
        .bind(changed)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    assert_eq!(
        apply(aging, json!({})).await?.status(),
        StatusCode::FORBIDDEN
    );
    sqlx::query(
        "INSERT INTO role_privileges(role_id,privilege_id)
        SELECT $1,id FROM privileges WHERE code='MEMORY_EDIT'",
    )
    .bind(f.role)
    .execute(&f.pool)
    .await?;
    for id in [Uuid::new_v4(), mixed, outside] {
        assert_eq!(apply(id, json!({})).await?.status(), StatusCode::NOT_FOUND);
    }
    assert_eq!(
        apply(aging, json!({"canonical_item_id":"bad"}))
            .await?
            .status(),
        StatusCode::UNPROCESSABLE_ENTITY
    );
    let response: Value = apply(stale, json!({}))
        .await?
        .error_for_status()?
        .json()
        .await?;
    assert_eq!(response["status"], "obsolete");
    assert!(response["resolved_at"].is_string());
    assert_eq!(
        apply(stale, json!({})).await?.status(),
        StatusCode::CONFLICT
    );
    let (a, b) = tokio::try_join!(apply(aging, json!({})), apply(aging, json!({})))?;
    let (ok, retry) = if a.status() == StatusCode::OK {
        (a, b)
    } else {
        (b, a)
    };
    assert_eq!(retry.status(), StatusCode::CONFLICT);
    let row: Value = ok.error_for_status()?.json().await?;
    assert_eq!(row["status"], "applied");
    assert!(row.get("resolved_by").is_none());
    assert!(
        sqlx::query_scalar::<_, bool>(
            "SELECT m.old_at IS NOT NULL AND m.old_reason='age:45d'
        AND m.revision=1 AND m.lock_version=2 AND f.resolved_by=$2 AND s.resolved_by IS NULL
        AND d.deleted_at IS NULL AND d.content='Example' FROM memory_findings f
        JOIN memory_items m ON m.id=f.primary_item_id JOIN memory_findings s ON s.id=$3
        JOIN memory_items d ON d.id=s.related_item_id WHERE f.id=$1"
        )
        .bind(aging)
        .bind(f.user)
        .bind(stale)
        .fetch_one(&f.pool)
        .await?
    );
    f.server.abort();
    Ok(())
}

#[tokio::test]
#[ignore = "requires the synchronized disposable Rust integration database"]
async fn postgres_memory_finding_apply_merges_evidence_without_publishing_private_sources()
-> Result<(), Error> {
    let f = fixture().await?;
    let base = f.url.trim_end_matches("/graph");
    sqlx::query(
        "INSERT INTO role_privileges(role_id,privilege_id)
        SELECT $1,id FROM privileges WHERE code='MEMORY_ADMIN'",
    )
    .bind(f.role)
    .execute(&f.pool)
    .await?;
    for shared in [false, true] {
        let mut tx = f.pool.begin().await?;
        let keep = note(&mut tx, f.agent).await?;
        let remove = note(&mut tx, f.agent).await?;
        let neighbor = note(&mut tx, f.agent).await?;
        let pair = decision(&mut tx, remove, Some(keep)).await?;
        let aging = decision(&mut tx, keep, None).await?;
        sqlx::query(
            "INSERT INTO memory_sources(id,item_id,source_kind,source_ref)
            VALUES(gen_random_uuid(),$1,'work','synthetic:private'),
            (gen_random_uuid(),$1,'test','synthetic:common'),
            (gen_random_uuid(),$2,'test','synthetic:common')",
        )
        .bind(remove)
        .bind(keep)
        .execute(&mut *tx)
        .await?;
        sqlx::query(
            "INSERT INTO memory_links(id,source_item_id,target_item_id,relation_type)
            VALUES(gen_random_uuid(),$1,$2,'related'),(gen_random_uuid(),$3,$1,'related')",
        )
        .bind(remove)
        .bind(keep)
        .bind(neighbor)
        .execute(&mut *tx)
        .await?;
        sqlx::query(
            "INSERT INTO memory_usages(id,item_id,agent_id,access_kind)
            VALUES(gen_random_uuid(),$1,$3,'read'),(gen_random_uuid(),$2,$3,'read')",
        )
        .bind(remove)
        .bind(keep)
        .bind(f.agent)
        .execute(&mut *tx)
        .await?;
        sqlx::query("UPDATE memory_items SET old_at=now(),old_reason='age:45d' WHERE id=$1")
            .bind(keep)
            .execute(&mut *tx)
            .await?;
        if shared {
            sqlx::query(
                "WITH config AS (INSERT INTO share_configs(id,resource_kind)
                VALUES(gen_random_uuid(),'document') RETURNING id)
                INSERT INTO documents(id,share_id,share_kind,title,owner_agent_id,provider_code,
                    resource_id,content,content_hash,search_text)
                SELECT $1,id,'document','Workshop',$2,'native',$1::uuid::text,'Original',
                    repeat('0',64),'The WORKSHOP welcomes beginners.' FROM config",
            )
            .bind(keep)
            .bind(f.agent)
            .execute(&mut *tx)
            .await?;
            sqlx::query("UPDATE memory_items SET node_kind='document' WHERE id=$1")
                .bind(keep)
                .execute(&mut *tx)
                .await?;
        }
        sqlx::query("UPDATE memory_items SET temporal='{}' WHERE id=$1")
            .bind(remove)
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        let apply = |id: Uuid| {
            f.client
                .post(format!("{base}/findings/{pair}/apply"))
                .bearer_auth(&f.token)
                .json(&json!({"canonical_item_id":id}))
                .send()
        };
        assert_eq!(apply(neighbor).await?.status(), StatusCode::CONFLICT);
        assert_eq!(apply(keep).await?.status(), StatusCode::CONFLICT);
        // A late storage failure must roll back transfers, including counts.
        sqlx::query(
            "UPDATE memory_items SET temporal=NULL,provider_code='unavailable' WHERE id=$1",
        )
        .bind(remove)
        .execute(&f.pool)
        .await?;
        assert_eq!(apply(keep).await?.status(), StatusCode::CONFLICT);
        assert!(sqlx::query_scalar::<_,bool>(
            "SELECT k.access_count=2 AND f.status='pending'
                AND (SELECT count(*) FROM memory_sources WHERE item_id=$1)=2
                AND (SELECT count(*) FROM memory_links WHERE $1 IN (source_item_id,target_item_id))=2
             FROM memory_items k JOIN memory_findings f ON f.related_item_id=k.id
             WHERE f.id=$2")
            .bind(remove).bind(pair).fetch_one(&f.pool).await?);
        sqlx::query("UPDATE memory_items SET provider_code='native' WHERE id=$1")
            .bind(remove)
            .execute(&f.pool)
            .await?;
        if shared {
            sqlx::query("UPDATE documents SET search_text='Workshop' WHERE id=$1")
                .bind(keep)
                .execute(&f.pool)
                .await?;
            assert_eq!(apply(keep).await?.status(), StatusCode::CONFLICT);
            sqlx::query(
                "UPDATE documents SET search_text='The WORKSHOP welcomes beginners.' WHERE id=$1",
            )
            .bind(keep)
            .execute(&f.pool)
            .await?;
        }
        let response = apply(if shared { remove } else { keep }).await?;
        let status = response.status();
        let body: Value = response.json().await?;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["status"], "applied");
        if shared {
            assert_eq!(body["details"]["canonical_priority"], "source_backed");
            assert_eq!(body["details"]["proposed_canonical_item_id"], json!(keep));
            assert_eq!(
                body["details"]["absorbed_sources"]
                    .as_array()
                    .unwrap()
                    .len(),
                2
            );
            assert_eq!(
                body["details"]["absorbed_links"].as_array().unwrap().len(),
                2
            );
            assert!(
                sqlx::query_scalar::<_, bool>(
                    "SELECT content='Original' AND revision=1 FROM documents WHERE id=$1"
                )
                .bind(keep)
                .fetch_one(&f.pool)
                .await?
            );
        }
        assert_eq!(apply(keep).await?.status(), StatusCode::CONFLICT);
        let persisted:bool=sqlx::query_scalar("SELECT k.access_count=4 AND k.deleted_at IS NULL
            AND (k.old_at IS NOT NULL)=$4 AND k.revision=1
            AND d.deleted_at IS NOT NULL AND d.deleted_by=$5 AND d.content=''
            AND a.status='obsolete'
            AND (SELECT count(*) FROM memory_usages WHERE item_id=k.id)=2
            AND (SELECT count(*) FROM memory_sources WHERE item_id=k.id AND source_ref='synthetic:common')=1
            AND NOT EXISTS(SELECT FROM memory_sources WHERE item_id=d.id)
            AND EXISTS(SELECT FROM memory_sources WHERE item_id=k.id AND source_ref='synthetic:private')<>$4
            AND EXISTS(SELECT FROM memory_links WHERE source_item_id=$6 AND target_item_id=k.id)<>$4
            AND NOT EXISTS(SELECT FROM memory_links WHERE d.id IN (source_item_id,target_item_id))
            FROM memory_items k,memory_items d,memory_findings a WHERE k.id=$1 AND d.id=$2 AND a.id=$3")
            .bind(keep).bind(remove).bind(aging).bind(shared).bind(f.user).bind(neighbor)
            .fetch_one(&f.pool).await?;
        assert!(persisted);
    }
    f.server.abort();
    Ok(())
}
