use super::super::graph_roots::tests::fixture;
use super::*;
use serde_json::json;

#[test]
fn memory_manual_link_filters_nested_metadata_and_internal_relations() {
    let source = Uuid::new_v4();
    let target = Uuid::new_v4();
    let legacy = serde_json::from_value::<Link>(json!({
        "source_item_id":source, "target_item_id":target, "relation_type":"supports",
        "confidence":" 0.5 ", "suggested":"yes"
    }))
    .unwrap();
    assert_eq!(legacy.confidence, 0.5);
    assert!(legacy.suggested);
    let parse = |relation: &str, metadata: Value| {
        serde_json::from_value::<Link>(json!({
            "source_item_id":source, "target_item_id":target, "relation_type":relation,
            "metadata":metadata,
        }))
        .unwrap()
        .validate()
    };
    for name in [
        "supports",
        "related_to",
        "depends_on",
        "supersedes",
        "contradicts",
        "precedes",
    ] {
        assert!(parse(name, json!({"details":[{"API-key":"[redacted]"}]})).is_ok());
    }
    assert!(parse("topic_contains", json!({})).is_err());
    assert!(parse("supports", json!({"details":[{" API_key ":"synthetic"}]})).is_err());
    assert!(parse("supports", json!({"details":["token: synthetic"]})).is_err());
}

#[tokio::test]
#[ignore = "requires the synchronized disposable Rust integration database"]
async fn postgres_memory_manual_link_rechecks_both_endpoints_and_preserves_the_first_receipt()
-> Result<(), Box<dyn std::error::Error>> {
    let f = fixture().await?;
    let [source, target, foreign, managed, evidence] = std::array::from_fn(|_| Uuid::new_v4());
    let mut tx = f.pool.begin().await?;
    for id in [source, target, foreign, managed, evidence] {
        sqlx::query("INSERT INTO public.memory_items(id,owner_agent_id,resource_id,title,content_hash,read_only)
            VALUES($1,$2,$1::uuid::text,'Synthetic graph node',repeat('0',64),true)")
            .bind(id).bind(if id == foreign { f.peer } else { f.agent }).execute(&mut *tx).await?;
    }
    sqlx::query(
        "UPDATE public.memory_items SET source_managed=true,managed_source_kind='topic',
        managed_source_ref='topic:'||id::text WHERE id=$1",
    )
    .bind(managed)
    .execute(&mut *tx)
    .await?;
    sqlx::query(
        "INSERT INTO public.memory_sources(id,item_id,source_kind,source_ref,metadata)
        VALUES(gen_random_uuid(),$1,'synthetic','synthetic:proof',
               jsonb_build_object('evidence_validator','unknown-proof'))",
    )
    .bind(evidence)
    .execute(&mut *tx)
    .await?;
    // Both endpoints have a retained manual source. Recall dates must not
    // remove them from an explicit link, including on an idempotent replay.
    sqlx::query(
        "WITH marked AS (
            UPDATE public.memory_items SET metadata='{\"evidence_validator\":\"conversation\"}',
              valid_until=now()-interval '1 day' WHERE id IN ($1,$2) RETURNING id
         ) INSERT INTO public.memory_sources(id,item_id,source_kind,source_ref)
           SELECT gen_random_uuid(),id,'manual','synthetic:manual' FROM marked",
    )
    .bind(source)
    .bind(target)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;

    let base = f.url.strip_suffix("/graph").unwrap();
    let send = |agent: Option<i32>, to: Uuid, confidence: f64| {
        let endpoint = match agent {
            Some(agent) => format!("{base}/links?actor_agent_id={agent}"),
            None => format!("{base}/links"),
        };
        f.client
            .post(endpoint)
            .bearer_auth(&f.token)
            .json(&json!({
                "source_item_id":source,"target_item_id":to,"relation_type":"supports",
                "confidence":confidence,"metadata":{"note":"Synthetic note"}
            }))
            .send()
    };
    let agent = Some(f.agent);
    let links = |id: Uuid| {
        f.client
            .get(format!(
                "{base}/items/{id}/links?actor_agent_id={}",
                f.agent
            ))
            .bearer_auth(&f.token)
            .send()
    };
    assert_eq!(links(evidence).await?.status(), StatusCode::FORBIDDEN);
    assert_eq!(
        send(agent, target, 1.0).await?.status(),
        StatusCode::FORBIDDEN
    );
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
    assert_eq!(
        send(None, target, 1.0).await?.status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        send(Some(f.peer), target, 1.0).await?.status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        send(agent, Uuid::new_v4(), 1.0).await?.status(),
        StatusCode::NOT_FOUND
    );
    for unavailable in [foreign, managed, evidence] {
        assert_eq!(
            send(agent, unavailable, 1.0).await?.status(),
            StatusCode::FORBIDDEN
        );
    }
    assert_eq!(
        send(agent, source, 1.0).await?.status(),
        StatusCode::UNPROCESSABLE_ENTITY
    );
    let mut listener = sqlx::postgres::PgListener::connect_with(&f.pool).await?;
    listener.listen("galaris_realtime").await?;
    let (a, b) = tokio::join!(send(agent, target, 0.75), send(agent, target, 0.75));
    let (a, b) = (a?, b?);
    assert_eq!(a.status(), StatusCode::CREATED);
    assert_eq!(b.status(), StatusCode::CREATED);
    let receipt: Value = a.json().await?;
    assert_eq!(receipt, b.json::<Value>().await?);
    assert_eq!(receipt["created_by_agent_id"], f.agent);
    assert_eq!(receipt["confidence"], 0.75);
    assert_eq!(receipt["metadata"]["note"], "Synthetic note");
    assert_eq!(
        receipt,
        send(agent, target, 0.1).await?.json::<Value>().await?
    );
    let notice = tokio::time::timeout(std::time::Duration::from_secs(2), async {
        loop {
            let item = listener.recv().await.unwrap();
            let event: Value = serde_json::from_str(item.payload()).unwrap();
            if event["name"] == "memory.invalidate" && event["data"]["agent_id"] == f.agent {
                break event;
            }
        }
    })
    .await?;
    assert_eq!(notice["data"], json!({"agent_id":f.agent}));
    let list = links(target)
        .await?
        .error_for_status()?
        .json::<Value>()
        .await?;
    assert_eq!(list, json!([receipt]));
    // Managing the agent does not give it access to its user's private
    // documents. Replaying a link after withdrawal must recheck the grant.
    let document = Uuid::new_v4();
    sqlx::query(
        "WITH config AS (
            INSERT INTO public.share_configs(id,resource_kind) VALUES ($1,'document') RETURNING id
        ), document AS (
            INSERT INTO public.documents(id,share_id,share_kind,title,owner_user_id,provider_code,
                resource_id,content,content_hash,summary_resource_id,summary_content,
                summary_content_hash,summary_size_bytes)
            SELECT $1,id,'document','Synthetic reference',$2,'native',$1::uuid::text,
                   'Private original',repeat('0',64),gen_random_uuid()::text,$3,
                   encode(sha256(convert_to($3,'UTF8')),'hex'),octet_length($3::text)
            FROM config RETURNING id
        ) INSERT INTO public.memory_items(id,owner_user_id,node_kind,resource_id,content_hash)
          SELECT id,$2,'document','',repeat('0',64) FROM document",
    )
    .bind(document)
    .bind(f.user)
    .bind("<p>Synthetic synopsis</p>")
    .execute(&f.pool)
    .await?;
    for (access, expected) in [
        (0, StatusCode::FORBIDDEN),
        (1, StatusCode::CREATED),
        (0, StatusCode::FORBIDDEN),
    ] {
        sqlx::query("UPDATE public.share_configs SET global_access=$2 WHERE id=$1")
            .bind(document)
            .bind(access)
            .execute(&f.pool)
            .await?;
        assert_eq!(send(agent, document, 1.0).await?.status(), expected);
    }
    sqlx::query("UPDATE public.share_configs SET global_access=1 WHERE id=$1")
        .bind(document)
        .execute(&f.pool)
        .await?;
    sqlx::query(
        "INSERT INTO public.document_sources(id,document_id,source_kind,source_ref,metadata)
        VALUES(gen_random_uuid(),$1,'synthetic','synthetic:proof',
               jsonb_build_object('evidence_validator','unknown-proof'))",
    )
    .bind(document)
    .execute(&f.pool)
    .await?;
    assert_eq!(
        send(agent, document, 1.0).await?.status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(links(document).await?.status(), StatusCode::FORBIDDEN);
    sqlx::query("UPDATE public.memory_links SET deleted_at=now() WHERE source_item_id=$1 AND target_item_id=$2")
        .bind(source)
        .bind(target)
        .execute(&f.pool)
        .await?;
    assert_eq!(
        send(agent, target, 1.0).await?.status(),
        StatusCode::CONFLICT
    );
    assert_eq!(links(target).await?.json::<Value>().await?, json!([]));
    grant("AGENT_MANAGE_ALL").await?;
    assert_eq!(
        send(agent, foreign, 1.0).await?.status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        send(None, managed, 1.0).await?.status(),
        StatusCode::FORBIDDEN
    );
    let admin = send(None, foreign, 1.0)
        .await?
        .error_for_status()?
        .json::<Value>()
        .await?;
    assert_eq!(admin["created_by_agent_id"], Value::Null);
    sqlx::query("UPDATE public.memory_items SET owner_agent_id=$2 WHERE id=$1")
        .bind(target)
        .bind(f.peer)
        .execute(&f.pool)
        .await?;
    assert_eq!(
        send(agent, target, 0.75).await?.status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        sqlx::query_scalar::<_, i64>(
            "SELECT count(*) FROM public.memory_links WHERE source_item_id=$1 AND created_by=$2",
        )
        .bind(source)
        .bind(f.user)
        .fetch_one(&f.pool)
        .await?,
        3
    );
    f.server.abort();
    Ok(())
}
