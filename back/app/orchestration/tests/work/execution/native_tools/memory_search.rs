use super::*;
use crate::app::orchestration::work::execution::checkpoint::{self, Kind};
use crate::app::{
    inference::worker, memory::recall_fixture as recall,
    mcp::native::ToolReceipt,
};
use std::sync::atomic::Ordering;
#[tokio::test]
#[ignore = "requires synchronized disposable PostgreSQL"]
async fn postgres_work_memory_search_rechecks_sealed_vectors_without_rebilling()
-> Result<(), Box<dyn std::error::Error>> {
    crate::core::tls::install_default();
    let settings = Settings::from_env()?;
    assert_eq!(settings.app_env, "test");
    assert_eq!(settings.database.name, "rust_test");
    let pool = database::pool(&settings.database);
    let store = InferenceStore::new(pool.clone());
    let key = Encryption::from_master_key(Some("synthetic recall fixture encryption key"), false)?;
    let (endpoint, count, server) = recall::server().await?;
    let mut tx = pool.begin().await?;
    let tag = Uuid::new_v4().simple().to_string();
    let provider:i32=sqlx::query_scalar("INSERT INTO llm_providers(name,provider_type,base_url,api_key,max_concurrent_calls,is_active)
        VALUES($1,'openai_compatible',$2,'synthetic-key',1,true) RETURNING id")
        .bind(format!("recall-{tag}")).bind(endpoint).fetch_one(&mut *tx).await?;
    let model:i32=sqlx::query_scalar("INSERT INTO llms(llm_provider_id,code,llm_name,label,cost_per_input_token,cost_per_output_token)
        VALUES($1,$2,'recall-chat','Synthetic chat',1,1) RETURNING id")
        .bind(provider).bind(&tag).fetch_one(&mut *tx).await?;
    let (claim, lease_token) = seed_work_model(&mut tx, WorkDriver::Internal, model, &tag).await?;
    let agent = claim.agent_id;
    let (previous, item) = recall::seed(&mut tx, provider, model, agent).await?;
    let request = InferenceRequest {
        run_id: claim.run_id,
        llm_id: model,
        origin: claim.origin(),
        prompt: "Recall a plant".into(),
        system_prompt: String::new(),
        history: Vec::new(),
        parameters: ModelParameters::default(),
        output: Output::Text,
        purpose: "agent.exec".into(),
        deadline_seconds: None,
    };
    let inference = Uuid::new_v4();
    submit_in(&store, &mut tx, inference, &request, &claim, lease_token).await?;
    tx.commit().await?;
    let result = tokio::time::timeout(
        std::time::Duration::from_secs(30),
        worker::execute(
            inference,
            &store,
            &pool,
            Some(&key),
            &CancellationToken::new(),
        ),
    )
    .await;
    server.abort();
    let mut tx = pool.begin().await?;
    let snapshot = store.read_in(&mut tx, inference).await?;
    let record: Option<Value> =
        sqlx::query_scalar("SELECT data->'native_tools' FROM work_attempts WHERE id=$1")
            .bind(claim.attempt_id)
            .fetch_one(&mut *tx)
            .await?;
    let restored = async {
        let Some(record) = record else {
            return Ok::<_, Box<dyn std::error::Error>>(false);
        };
        let proof = checkpoint::read(
            &mut tx,
            claim.work_id,
            claim.attempt_id,
            Kind::Tools,
            &record,
        )
        .await?;
        let (_, _, _, reads): (Uuid, Uuid, Uuid, Vec<ToolReceipt>) =
            serde_json::from_str(&key.decrypt(proof["record"].as_str().unwrap())?)?;
        let ctx = Context::Work { claim, lease_token };
        assert_eq!(reads.len(), 4);
        for (index, receipt) in reads.iter().enumerate() {
            assert_eq!(receipt.memory_query.is_some(), index != 1);
            receipt.verify(&mut tx, &ctx, &key).await?;
        }
        let mut swapped = reads[0].clone();
        swapped.memory_query = reads[3].memory_query.clone();
        assert!(swapped.verify(&mut tx, &ctx, &key).await.is_err());
        let receipt = &reads[0];
        sqlx::query("UPDATE memory_items SET deleted_at=now() WHERE id=$1")
            .bind(item)
            .execute(&mut *tx)
            .await?;
        Ok(receipt.memory_query.is_some() && receipt.verify(&mut tx, &ctx, &key).await.is_err())
    }
    .await;
    tx.rollback().await?;
    sqlx::query("UPDATE params SET value=$1 WHERE name='llm_profile_id'")
        .bind(previous)
        .execute(&pool)
        .await?;
    result??;
    assert_eq!(
        snapshot.status,
        InferenceState::Completed,
        "{:?}",
        snapshot.attempts
    );
    assert!(restored?);
    assert_eq!(count.load(Ordering::SeqCst), 1);
    Ok(())
}
