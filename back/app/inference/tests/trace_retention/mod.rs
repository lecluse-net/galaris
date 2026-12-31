use super::*;
use uuid::Uuid;

#[tokio::test]
#[ignore = "requires synchronized disposable PostgreSQL"]
async fn postgres_llm_trace_retention_waits_for_process_delivery_and_active_consumers()
-> Result<(), Box<dyn std::error::Error>> {
    let pool = PgPool::connect(&std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL")?).await?;
    assert_eq!(
        sqlx::query_scalar::<_, String>("SELECT current_database()")
            .fetch_one(&pool)
            .await?,
        "rust_test"
    );
    // All fixtures roll back, and this cutoff excludes other test suites.
    let before = "0900-02-01T12:00:00Z".parse::<DateTime<Utc>>()?;
    let mut tx = pool.begin().await?;
    let run = Uuid::new_v4();
    let fixture = include_str!("../../trace_retention/consumers.sql");
    let (parent, child, round, attempt): (Uuid, Uuid, Uuid, Uuid) = sqlx::query_as(fixture)
        .bind(run)
        .bind(before)
        .fetch_one(&mut *tx)
        .await?;
    sqlx::query(include_str!("../../trace_retention/calls.sql"))
        .bind(run)
        .bind(before)
        .bind(parent)
        .bind(round)
        .bind(attempt)
        .execute(&mut *tx)
        .await?;
    assert_eq!(prune(&mut tx, before).await?, 0);
    sqlx::query("UPDATE work SET status='SUCCESS' WHERE id=$1")
        .bind(child)
        .execute(&mut *tx)
        .await?;
    assert_eq!(prune(&mut tx, before).await?, 1);
    // Delivery alone cannot release an unresolved Process await.
    let delivery = "UPDATE conversation_process_links SET notification_state='DELIVERED'
                    WHERE process_run_id=$1";
    let mut delivered = sqlx::Acquire::begin(&mut tx).await?;
    sqlx::query(delivery)
        .bind(run)
        .execute(&mut *delivered)
        .await?;
    assert_eq!(prune(&mut delivered, before).await?, 0);
    delivered.rollback().await?;
    sqlx::query("UPDATE process_runs SET await_resolved_at=now() WHERE id=$1")
        .bind(run)
        .execute(&mut *tx)
        .await?;
    assert_eq!(prune(&mut tx, before).await?, 0);
    sqlx::query(delivery).bind(run).execute(&mut *tx).await?;
    assert_eq!(prune(&mut tx, before).await?, 1);
    let compacted: bool = sqlx::query_scalar(
        r#"SELECT deleted_at IS NULL AND cost=0.75 AND total_tokens=5
        AND usage->>'trace_retention'='expired' AND usage->>'marker'='keep'
        AND prompt=repeat('é',500) AND raw_response='' AND system_prompt='' AND response_text=''
        AND reasoning='' AND request_messages='[]' AND first_output_at=started_at
        AND tool_calls='[{"id":"a","name":"read","status":"completed"}]'
        FROM llm_calls WHERE process_run_id=$1"#,
    )
    .bind(run)
    .fetch_one(&mut *tx)
    .await?;
    assert!(compacted);
    sqlx::query("UPDATE conversation_rounds SET delivery_state='SKIPPED' WHERE id=$1")
        .bind(round)
        .execute(&mut *tx)
        .await?;
    assert_eq!(prune(&mut tx, before).await?, 1);
    sqlx::query("UPDATE llm_inference_attempts SET final_sequence=1 WHERE id=$1")
        .bind(attempt)
        .execute(&mut *tx)
        .await?;
    assert_eq!(prune(&mut tx, before).await?, 1);
    // Simulate another retention period to check idempotence independently
    // of the update timestamp.
    sqlx::query("UPDATE llm_calls SET updated_at=completed_at WHERE agent_run_id=$1 AND usage->>'trace_retention'='expired'")
        .bind(run).execute(&mut *tx).await?;
    assert_eq!(prune(&mut tx, before).await?, 0);
    let remaining: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM llm_calls WHERE agent_run_id=$1 AND response_text='Answer'",
    )
    .bind(run)
    .fetch_one(&mut *tx)
    .await?;
    assert_eq!(remaining, 4);
    sqlx::query("INSERT INTO llm_calls(id,provider_name,requested_model,effective_model,status,stream,
       request_messages,prompt,system_prompt,response_text,reasoning,tool_calls,usage,input_tokens,output_tokens,
       total_tokens,cache_read_tokens,cache_write_tokens,reasoning_tokens,created_at,started_at,completed_at,duration,updated_at)
       SELECT gen_random_uuid(),'fixture','test','test','completed',false,'[]','sample','','','','[]','{}',
         0,0,0,0,0,0,$1,$1,$1,0,$1 FROM generate_series(1,101)")
       .bind(before-TimeDelta::days(1)).execute(&mut *tx).await?;
    assert_eq!(prune(&mut tx, before).await?, 100);
    assert_eq!(prune(&mut tx, before).await?, 1);
    // A compact failed retry has no text columns to clear. It must still
    // receive clearance, otherwise this run's stream can never expire.
    sqlx::query(
        "UPDATE llm_inferences SET request=jsonb_build_object('run_file',repeat('a',64))
         WHERE id=(SELECT inference_id FROM llm_inference_attempts WHERE id=$1)",
    )
    .bind(attempt)
    .execute(&mut *tx)
    .await?;
    let failed = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO llm_calls(id,inference_attempt_id,provider_name,requested_model,effective_model,
         status,stream,request_messages,prompt,system_prompt,response_text,reasoning,tool_calls,usage,
         input_tokens,output_tokens,total_tokens,cache_read_tokens,cache_write_tokens,reasoning_tokens,
         created_at,started_at,completed_at,duration,updated_at)
         VALUES($1,$2,'fixture','test','test','failed',true,'[]','','','','','[]','{}',
                2,3,5,0,0,0,$3,$3,$3,0,$3)",
    )
    .bind(failed)
    .bind(attempt)
    .bind(before - TimeDelta::days(1))
    .execute(&mut *tx)
    .await?;
    assert_eq!(prune(&mut tx, before).await?, 1);
    assert!(sqlx::query_scalar::<_, bool>(
        "SELECT usage->>'trace_retention'='expired' AND total_tokens=5 FROM llm_calls WHERE id=$1"
    )
    .bind(failed)
    .fetch_one(&mut *tx)
    .await?);
    tx.rollback().await?;
    Ok(())
}
