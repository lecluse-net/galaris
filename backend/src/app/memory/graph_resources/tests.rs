use crate::app::memory::{graph_roots::tests::fixture, indexing};
use serde_json::{Value, json};
use uuid::Uuid;

#[tokio::test]
#[ignore = "requires synchronized disposable PostgreSQL"]
async fn postgres_memory_graph_same_order_rechecks_both_sources()
-> Result<(), Box<dyn std::error::Error>> {
    let f = fixture().await?;
    let mut tx = f.pool.begin().await?;
    let invoice = Uuid::new_v4();
    let delivery = Uuid::new_v4();
    for (id, title) in [(invoice, "Invoice"), (delivery, "Delivery")] {
        sqlx::query(
            "WITH config AS (
            INSERT INTO public.share_configs(id,resource_kind)
            VALUES(gen_random_uuid(),'document') RETURNING id
        ) INSERT INTO public.documents(id,share_id,share_kind,title,owner_agent_id,provider_code,
            resource_id,content,content_hash,content_profile_version,search_text)
            SELECT $1,id,'document',$3,$2,'native',$1::uuid::text,$3,
                encode(sha256(convert_to($3,'UTF8')),'hex'),1,$3 FROM config",
        )
        .bind(id)
        .bind(f.agent)
        .bind(title)
        .execute(&mut *tx)
        .await?;
        indexing::documents::refresh(&mut tx, Some(id), None).await?;
        sqlx::query("WITH analysis AS (
            INSERT INTO public.resource_index_contents(id,analysis_key,content_hash,generated_summary,generated_keywords)
            SELECT gen_random_uuid(),id::text,content_hash,'','[]' FROM public.documents WHERE id=$1 RETURNING *
        ) INSERT INTO public.resource_index_sources(id,source_kind,source_key,uri,fingerprint,content_id)
            SELECT gen_random_uuid(),'document',$1,concat('document://',$1::uuid),content_hash,id FROM analysis")
            .bind(id).execute(&mut *tx).await?;
    }
    let link: Uuid = sqlx::query_scalar(
        "INSERT INTO public.resource_index_links(id,source_id,target_id,relation,state,evidence)
        SELECT gen_random_uuid(),a.id,b.id,'same_order','confirmed','{}'
        FROM public.resource_index_sources a,public.resource_index_sources b
        WHERE a.source_key=$1 AND b.source_key=$2 RETURNING id",
    )
    .bind(invoice)
    .bind(delivery)
    .fetch_one(&mut *tx)
    .await?;
    tx.commit().await?;
    let expand = |children: bool| {
        f.client
            .post(format!("{}/expand", f.url))
            .bearer_auth(&f.token)
            .json(&json!({"agent_id":f.agent,"item_id":invoice,"children_only":children}))
            .send()
    };
    let page: Value = expand(false).await?.error_for_status()?.json().await?;
    assert_eq!(page["nodes"].as_array().unwrap().len(), 1, "{page}");
    assert_eq!(page["nodes"][0]["id"], json!(delivery));
    assert_eq!(page["nodes"][0]["relation_count"], 1);
    assert_eq!(page["edges"][0]["id"], json!(link));
    assert_eq!(page["edges"][0]["relation_type"], "same_order");
    let children: Value = expand(true).await?.error_for_status()?.json().await?;
    assert_eq!(children["edges"], json!([]));
    let roots: Value = f
        .client
        .post(format!("{}/roots", f.url))
        .bearer_auth(&f.token)
        .json(&json!({"agent_id":f.agent}))
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    assert!(
        roots["edges"]
            .as_array()
            .unwrap()
            .iter()
            .any(|e| e["id"] == json!(link)),
        "{roots}"
    );
    sqlx::query(
        "UPDATE public.resource_index_sources SET fingerprint=repeat('0',64) WHERE source_key=$1",
    )
    .bind(delivery)
    .execute(&f.pool)
    .await?;
    let stale: Value = expand(false).await?.error_for_status()?.json().await?;
    assert_eq!(stale["nodes"], json!([]));
    assert_eq!(stale["edges"], json!([]));
    sqlx::query("UPDATE public.resource_index_sources SET fingerprint=(SELECT content_hash FROM public.documents WHERE id=$1) WHERE source_key=$1")
        .bind(delivery).execute(&f.pool).await?;
    sqlx::query("UPDATE public.share_configs SET deleted_at=now() WHERE id=(SELECT share_id FROM public.documents WHERE id=$1)")
        .bind(delivery).execute(&f.pool).await?;
    let hidden: Value = expand(false).await?.error_for_status()?.json().await?;
    assert_eq!(hidden["nodes"], json!([]));
    assert_eq!(hidden["edges"], json!([]));
    f.server.abort();
    Ok(())
}
