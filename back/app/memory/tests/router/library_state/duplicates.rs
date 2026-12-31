use super::*;

pub(super) async fn exercise(
    pool: &PgPool,
    agent: i32,
    peer: i32,
    request: impl Fn() -> reqwest::RequestBuilder,
) -> TestResult<()> {
    let mut db = pool.begin().await?;
    let original: Option<String> = sqlx::query_scalar(
        "SELECT value FROM public.params WHERE name='llm_profile_id' FOR UPDATE",
    )
    .fetch_one(&mut *db)
    .await?;
    let tag = Uuid::new_v4().simple().to_string();
    let profile: String = sqlx::query_scalar(
        r#"WITH provider AS (
             INSERT INTO public.llm_providers(name,provider_type,base_url)
             VALUES($1,'openai_compatible','https://synthetic.invalid/v1') RETURNING id
           ), model AS (
             INSERT INTO public.llms(llm_provider_id,code,llm_name,label,primary_capability,service_capabilities)
             SELECT id,$1,'memory-vector','Fixture','embedding','["embedding"]' FROM provider RETURNING id
           )
           INSERT INTO public.llm_profiles(code,label,created_at,updated_at,vector_llm_id)
           SELECT $1,'Duplicate fixture',now(),now(),id FROM model RETURNING id::text"#,
    )
    .bind(&tag)
    .fetch_one(&mut *db)
    .await?;
    sqlx::query("UPDATE public.params SET value=$1 WHERE name='llm_profile_id'")
        .bind(&profile)
        .execute(&mut *db)
        .await?;
    let model = crate::app::inference::configured_embeddings::current(&mut db)
        .await?
        .unwrap();
    for owner in [agent, agent, peer] {
        let memory = seed_memory(&mut db, owner).await?;
        sqlx::query(
            "INSERT INTO public.memory_embedding_chunks
             (item_id, source_fingerprint, model_key, model_code, dimensions, chunk_index, text, embedding)
             SELECT $1,'',$2,'fixture',3,i,'passage','[1,0,0]'::public.vector FROM generate_series(0,1) i",
        )
        .bind(memory)
        .bind(model.key())
        .execute(&mut *db)
        .await?;
        sqlx::query(
            "INSERT INTO public.memory_items
             (id,owner_agent_id,resource_id,title,content_hash,node_kind,source_managed,
              managed_source_kind,managed_source_ref,read_only,file_sha256)
             VALUES(gen_random_uuid(),$1,$2,'Fixture',repeat('0',64),'attachment',true,
                    'attachment',$2,true,repeat('a',64))",
        )
        .bind(owner)
        .bind(memory.to_string())
        .execute(&mut *db)
        .await?;
    }
    db.commit().await?;

    // Restore the installation setting before evaluating either HTTP response.
    let configured = request().send().await;
    let disabled =
        sqlx::query("UPDATE public.params SET value='0' WHERE name='llm_profile_id' AND value=$1")
            .bind(&profile)
            .execute(pool)
            .await?;
    assert_eq!(disabled.rows_affected(), 1);
    let degraded = request().send().await;
    let restored =
        sqlx::query("UPDATE public.params SET value=$1 WHERE name='llm_profile_id' AND value='0'")
            .bind(original)
            .execute(pool)
            .await?;
    assert_eq!(restored.rows_affected(), 1);
    sqlx::query("DELETE FROM public.llm_profiles WHERE code=$1")
        .bind(&tag)
        .execute(pool)
        .await?;
    sqlx::query("DELETE FROM public.llms WHERE code=$1")
        .bind(&tag)
        .execute(pool)
        .await?;
    sqlx::query("DELETE FROM public.llm_providers WHERE name=$1")
        .bind(&tag)
        .execute(pool)
        .await?;
    let configured: Value = configured?.error_for_status()?.json().await?;
    assert_eq!(configured["threshold"], 0.95);
    assert_eq!(configured["degraded"], false);
    assert_eq!(configured["total_pairs"], 2);
    assert_eq!(configured["has_more"], true);
    assert_eq!(configured["pairs"].as_array().unwrap().len(), 1);
    let degraded: Value = degraded?.error_for_status()?.json().await?;
    assert_eq!(degraded["degradation_reason"], "embedding_not_configured");
    assert_eq!(degraded["total_pairs"], 1);
    assert_eq!(degraded["has_more"], false);
    assert_eq!(degraded["pairs"][0]["owner_agent_id"], agent);
    assert_eq!(degraded["pairs"][0]["similarity"].as_f64(), Some(1.0));
    Ok(())
}
