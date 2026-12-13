use crate::app::memory::graph_roots::tests::fixture;
use serde_json::{Value, json};
use uuid::Uuid;

#[tokio::test]
#[ignore = "requires synchronized disposable PostgreSQL"]
async fn postgres_memory_search_indexed_resource_acl() -> Result<(), Box<dyn std::error::Error>> {
    let f = fixture().await?;
    let id = Uuid::new_v4();
    let mut tx = f.pool.begin().await?;
    let content: Uuid = sqlx::query_scalar(
        "INSERT INTO public.resource_index_contents(id,analysis_key,content_hash,generated_summary,
          generated_keywords,analysis_version,contact_evidence)
         VALUES(gen_random_uuid(),$1,repeat('a',64),'','[\"synthétique\"]',3,'[]') RETURNING id",
    )
    .bind(id.to_string())
    .fetch_one(&mut *tx)
    .await?;
    sqlx::query("INSERT INTO public.resource_index_passages(id,content_id,position,locator,text)
        VALUES(gen_random_uuid(),$1,0,'{}','Dossier Cobaltfloré ABC-607'),(gen_random_uuid(),$1,1,'{}','Montant total 76 euros')")
        .bind(content).execute(&mut *tx).await?;
    for (doc, owner, title) in [
        (id, f.agent, "Synthetic invoice"),
        (Uuid::new_v4(), f.peer, "Private invoice"),
    ] {
        sqlx::query("WITH config AS (
            INSERT INTO public.share_configs(id,resource_kind)
            VALUES(gen_random_uuid(),'document') RETURNING id
        ) INSERT INTO public.documents(id,share_id,share_kind,title,owner_agent_id,provider_code,
            resource_id,content,content_hash,content_profile_version,search_text)
            SELECT $1,id,'document',$3,$2,'native',$1::uuid::text,'Example',repeat('a',64),1,'' FROM config")
            .bind(doc).bind(owner).bind(title).execute(&mut *tx).await?;
        sqlx::query("INSERT INTO public.resource_index_sources(id,source_kind,source_key,uri,fingerprint,content_id)
            VALUES(gen_random_uuid(),'document',$1,concat('document://',$1::uuid),repeat('a',64),$2)")
            .bind(doc).bind(content).execute(&mut *tx).await?;
    }
    tx.commit().await?;
    let search = |query: &str, keyword: Option<&str>| {
        f.client
        .post(format!("{}/search",f.url.strip_suffix("/graph").unwrap())).bearer_auth(&f.token)
        .json(&json!({"query":query,"keyword":keyword,"agent_id":f.agent,"node_kinds":["document"]})).send()
    };
    let hits: Value = search("cobaltflore", Some("synthétique"))
        .await?
        .error_for_status()?
        .json()
        .await?;
    assert_eq!(hits.as_array().unwrap().len(), 1, "{hits}");
    assert_eq!(hits[0]["uri"], format!("document://{id}"));
    assert_eq!(hits[0]["source_refs"], json!([format!("document://{id}")]));
    assert_eq!(hits[0]["title"], "Synthetic invoice");
    assert_eq!(hits[0]["revision"], 1);
    let answer: Value = search("Quel montant pour ABC-607 ?", None)
        .await?
        .error_for_status()?
        .json()
        .await?;
    assert_eq!(answer[0]["excerpt"], "Montant total 76 euros");
    let missing: Value = search("cobaltflore", Some("absent"))
        .await?
        .error_for_status()?
        .json()
        .await?;
    assert_eq!(missing, json!([]));
    sqlx::query("UPDATE public.documents SET summary_content='<p>Amberquartz</p>' WHERE id=$1")
        .bind(id)
        .execute(&f.pool)
        .await?;
    let summary: Value = search("Amberquartz", None)
        .await?
        .error_for_status()?
        .json()
        .await?;
    assert_eq!(summary[0]["excerpt"], "Amberquartz");
    sqlx::query("UPDATE public.documents SET content_hash=repeat('b',64) WHERE id=$1")
        .bind(id)
        .execute(&f.pool)
        .await?;
    let stale: Value = search("cobaltflore", None)
        .await?
        .error_for_status()?
        .json()
        .await?;
    assert_eq!(stale, json!([]));
    // At limit one, 24 higher-scoring passages would otherwise occupy the
    // whole candidate window and hide the only source written in 2024.
    sqlx::query("WITH config AS (
        INSERT INTO public.share_configs(id,resource_kind)
        SELECT gen_random_uuid(),'document' FROM generate_series(1,26) RETURNING id
    ), numbered AS (SELECT id,row_number() OVER () AS n FROM config),
    documents AS (
        INSERT INTO public.documents(id,share_id,share_kind,title,owner_agent_id,provider_code,
          resource_id,content,content_hash,content_profile_version,search_text)
        SELECT gen_random_uuid(),id,'document',
          CASE WHEN n=1 THEN '2024-06-02 Receipt' ELSE '2023-02-01 Cobaltflore' END,
          $1,'native',id::text,'Example',repeat('a',64),1,'' FROM numbered RETURNING id
    ) INSERT INTO public.resource_index_sources(id,source_kind,source_key,uri,fingerprint,content_id)
        SELECT gen_random_uuid(),'document',id,concat('document://',id),repeat('a',64),$2 FROM documents")
        .bind(f.agent).bind(content).execute(&f.pool).await?;
    let dated: Value = f
        .client
        .post(format!("{}/search", f.url.strip_suffix("/graph").unwrap()))
        .bearer_auth(&f.token)
        .json(
            &json!({"query":"Cobaltflore written in 2024","agent_id":f.agent,
             "node_kinds":["document"],"limit":1}),
        )
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    assert_eq!(dated[0]["title"], "2024-06-02 Receipt", "{dated}");
    f.server.abort();
    Ok(())
}
