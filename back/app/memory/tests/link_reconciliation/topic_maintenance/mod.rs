use super::*;
use crate::core::params::crypto::Encryption;

fn chunk(id: u128, owner: Option<i32>, x: f32, y: f32) -> Chunk {
    let mut bytes = vec![0, 2, 0, 0];
    bytes.extend(x.to_be_bytes());
    bytes.extend(y.to_be_bytes());
    (Uuid::from_u128(id), owner, bytes)
}

#[test]
fn memory_topic_suggestions_keep_transitive_clusters_private_and_rank_each_kind() {
    let mut rows = vec![
        chunk(1, None, 1., 0.),
        chunk(2, None, 1., 0.),
        chunk(3, None, 0., 1.),
        chunk(4, Some(7), 1., 0.),
        chunk(5, Some(7), 0.8, 0.6),
        chunk(6, Some(7), 0.28, 0.96),
        chunk(7, Some(7), -1., 0.),
        chunk(8, Some(7), -1., 0.),
        chunk(9, Some(8), -1., 0.),
        chunk(10, Some(8), -1., 0.),
        chunk(11, Some(7), 0., 0.),
    ];
    rows.extend((12..120).map(|id| chunk(id, Some(7), 1., 0.)));
    let id = Uuid::from_u128;
    let links = BTreeMap::from([(id(3), (4..=10).map(id).collect())]);
    let plan = compute(
        rows.into_iter().collect(),
        links,
        "fixture",
        &CancellationToken::new(),
    )
    .unwrap();
    let members: Vec<_> = plan
        .iter()
        .filter(|item| item.relation_type == "topic_membership_candidate")
        .collect();
    assert_eq!(members.len(), 108);
    assert!(members.iter().all(|item| item.source_item_id == id(2)));
    assert_eq!(members[0].target_item_id, id(12));
    assert_eq!(members[107].target_item_id, id(119));
    assert!(
        plan.iter()
            .any(|item| item.relation_type == "topic_merge_candidate"
                && item.source_item_id == id(1)
                && item.target_item_id == id(2))
    );
    assert!(
        plan.iter()
            .any(|item| item.relation_type == "topic_membership_anomaly"
                && item.source_item_id == id(3)
                && item.target_item_id == id(4))
    );
    let splits: Vec<_> = plan
        .iter()
        .filter(|item| item.relation_type == "topic_split_candidate")
        .collect();
    assert_eq!(splits.len(), 1);
    let meta = &splits[0].metadata;
    assert_eq!(meta["topic_item_id"], json!(id(3)));
    assert_eq!(meta["owner_agent_id"], 7);
    assert_eq!(meta["first_group"], json!([id(4), id(5), id(6)]));
    assert_eq!(meta["second_group"], json!([id(7), id(8)]));

    // A manually grouped memory is not an orphan. A zero-vector source
    // drops out of the index and must not hide an otherwise eligible target.
    let rows = vec![
        chunk(1, None, 1., 0.),
        chunk(2, Some(7), 0., 1.),
        chunk(3, Some(7), 1., 0.),
        chunk(4, Some(7), 0., 0.),
        chunk(5, Some(7), 1., 0.),
    ];
    let links = BTreeMap::from([
        (id(2), BTreeSet::from([id(3)])),
        (id(4), BTreeSet::from([id(5)])),
    ]);
    let plan = compute(
        rows.into_iter().collect(),
        links,
        "fixture",
        &CancellationToken::new(),
    )
    .unwrap();
    assert_eq!(plan.len(), 1);
    assert_eq!(plan[0].relation_type, "topic_membership_candidate");
    assert_eq!(plan[0].target_item_id, id(5));
}

#[tokio::test]
#[ignore = "requires the synchronized disposable Rust integration database"]
async fn postgres_memory_topic_suggestions_use_current_vectors_and_canonical_memberships()
-> Result<(), Box<dyn std::error::Error>> {
    use crate::app::memory::router::tests::seed_agent;
    use crate::core::{database, settings::Settings};

    let settings = Settings::from_env()?;
    assert_eq!(settings.app_env, "test");
    assert_eq!(settings.database.name, "rust_test");
    let pool = database::pool(&settings.database);
    let mut tx = pool.begin().await?;
    let (owner, _, _) = seed_agent(&mut tx).await?;
    let tag = Uuid::new_v4().simple().to_string();
    sqlx::query(
        r#"WITH provider AS (
            INSERT INTO public.llm_providers(name,provider_type,base_url)
            VALUES($1,'openai_compatible','https://synthetic.invalid/v1') RETURNING id
        ), model AS (
            INSERT INTO public.llms(llm_provider_id,code,llm_name,label,primary_capability,service_capabilities)
            SELECT id,$1,'memory-vector','Fixture','embedding','["embedding"]' FROM provider RETURNING id
        ), profile AS (
            INSERT INTO public.llm_profiles(code,label,created_at,updated_at,vector_llm_id)
            SELECT $1,'Topic fixture',now(),now(),id FROM model RETURNING id
        )
        UPDATE public.params SET value=profile.id::text FROM profile WHERE name='llm_profile_id'"#,
    )
    .bind(&tag)
    .execute(&mut *tx)
    .await?;
    let model = configured_embeddings::current(&mut tx).await?.unwrap();
    assert!(suggestions(&mut tx).await?.is_none());
    let topic = Uuid::new_v4();
    let memory = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO public.memory_items
         (id,owner_agent_id,resource_id,title,content_hash,source_managed,read_only,
          managed_source_kind,managed_source_ref)
         VALUES ($1,NULL,$1::uuid::text,'Topic',repeat('0',64),true,true,'topic','topic:'||$1::uuid::text),
                ($2,$3,$2::uuid::text,'Memory',repeat('1',64),false,false,NULL,NULL)",
    )
    .bind(topic)
    .bind(memory)
    .bind(owner)
    .execute(&mut *tx)
    .await?;
    sqlx::query(
        "INSERT INTO public.memory_embedding_chunks
            (item_id,source_fingerprint,model_key,model_code,dimensions,chunk_index,text,embedding)
         VALUES ($1,'',$3,'fixture',2,0,'topic','[1,0]'),
                ($2,'',$3,'fixture',2,0,'memory','[1,1]'),
                ($2,'',$3,'fixture',2,1,'memory','[1,-1]'),
                ($2,'stale',$3,'fixture',2,2,'other','[-1,0]')",
    )
    .bind(topic)
    .bind(memory)
    .bind(model.key())
    .execute(&mut *tx)
    .await?;
    let plan = suggestions(&mut tx).await?.unwrap();
    assert_eq!(plan.len(), 1);
    assert_eq!(plan[0].source_item_id, topic);
    assert_eq!(plan[0].target_item_id, memory);
    assert_eq!(plan[0].confidence, 1.0);
    assert_eq!(plan[0].metadata["model_key"], model.key());
    let encryption =
        Encryption::from_master_key(Some("synthetic legacy master passphrase 01"), false).unwrap();
    sqlx::query("UPDATE public.llm_providers SET api_key=$1 WHERE name=$2")
        .bind(encryption.encrypt("synthetic"))
        .bind(&tag)
        .execute(&mut *tx)
        .await?;
    // Provider credentials never enter this local computation.
    let restored = suggestions(&mut tx).await?.unwrap();
    assert_eq!(restored.len(), 1);
    assert_eq!(restored[0].target_item_id, memory);
    sqlx::query(
        "INSERT INTO public.memory_links(id,source_item_id,target_item_id,relation_type)
         VALUES (gen_random_uuid(),$1,$2,'topic_contains')",
    )
    .bind(topic)
    .bind(memory)
    .execute(&mut *tx)
    .await?;
    assert!(
        suggestions(&mut tx)
            .await?
            .unwrap()
            .is_empty()
    );
    tx.rollback().await?;
    Ok(())
}
