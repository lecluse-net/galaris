use super::*;
use crate::app::inference::store::{EventData, InferenceState, InferenceStore};
use serde_json::json;
use uuid::Uuid;

#[tokio::test]
#[ignore = "requires synchronized disposable PostgreSQL"]
async fn postgres_llm_event_retention_preserves_replay_receipts_and_live_attempts()
-> Result<(), Box<dyn std::error::Error>> {
    let pool = PgPool::connect(&std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL")?).await?;
    assert_eq!(
        sqlx::query_scalar::<_, String>("SELECT current_database()")
            .fetch_one(&pool)
            .await?,
        "rust_test",
    );
    // Keep the worker's database-wide selector away from unrelated fixtures.
    let now = "1001-02-01T12:00:00Z".parse::<DateTime<Utc>>()?;
    let cutoff = now - TimeDelta::minutes(10);
    let old = cutoff - TimeDelta::minutes(1);
    let inference = Uuid::new_v4();
    let mut tx = pool.begin().await?;
    sqlx::query(
        "INSERT INTO llm_inferences(id,request,status,generation,event_sequence,created_at)
        VALUES($1,'{}','running',5,4,$2)",
    )
    .bind(inference)
    .bind(old)
    .execute(&mut *tx)
    .await?;
    let receipt = json!({"success":true,"result":"Synthetic completed answer"});
    let attempts=sqlx::query_scalar::<_,Uuid>(
        "INSERT INTO llm_inference_attempts(id,inference_id,number,status,completed_at,final_sequence,result)
         SELECT gen_random_uuid(),$1,n,CASE n WHEN 5 THEN 'running' ELSE 'completed' END,
            CASE n WHEN 2 THEN $2::timestamptz ELSE $3::timestamptz END,
            CASE WHEN n<>3 THEN 4 END, CASE WHEN n<>4 THEN $4::jsonb END
         FROM generate_series(1,5) n RETURNING id"
    ).bind(inference).bind(cutoff).bind(old).bind(&receipt).fetch_all(&mut *tx).await?;
    let calls: Vec<Uuid> = (0..10).map(|_| Uuid::new_v4()).collect();
    sqlx::query(
        "INSERT INTO llm_calls(id,inference_attempt_id,provider_name,requested_model,effective_model,
         status,stream,request_messages,prompt,system_prompt,response_text,reasoning,tool_calls,usage,
         input_tokens,output_tokens,total_tokens,cache_read_tokens,cache_write_tokens,reasoning_tokens,
         started_at,completed_at,duration,created_at,updated_at,deleted_at,purpose,cost,first_output_at)
         SELECT call_id,($2::uuid[])[n],'Synthetic','test','test',
            CASE n WHEN 6 THEN 'running' WHEN 8 THEN 'error' WHEN 9 THEN 'cancelled' ELSE 'completed' END,
            true,'[]','Prompt','','Answer','','[]','{}',2,3,5,0,0,0,
            $3::timestamptz-interval '10 seconds',CASE n WHEN 7 THEN $4::timestamptz ELSE $3 END,
            10,$3,$3,CASE n WHEN 1 THEN $3 END,'agent.exec',0.75,CASE n WHEN 9 THEN $3 END
         FROM unnest($1::uuid[]) WITH ORDINALITY AS ids(call_id,n)"
    ).bind(&calls).bind(&attempts).bind(old).bind(cutoff).execute(&mut *tx).await?;
    sqlx::query(
        "INSERT INTO llm_call_events(id,call_id,sequence,created_at,payload)
         SELECT gen_random_uuid(),call_id,1,$2,jsonb_build_object('kind','wire') FROM unnest($1::uuid[]) call_id"
    ).bind(&calls).bind(old).execute(&mut *tx).await?;
    let tool = old - TimeDelta::seconds(4);
    for (number, at, message) in [
        (
            2,
            old - TimeDelta::seconds(12),
            json!({"type":"text","content":"Before start"}),
        ),
        (
            3,
            old - TimeDelta::seconds(9),
            json!({"type":"text","content":" \t\n"}),
        ),
        (4, tool, json!({"type":"tool","tool_name":"Lookup"})),
    ] {
        sqlx::query("INSERT INTO llm_call_events(id,call_id,sequence,created_at,payload,inference_id,inference_sequence)
            VALUES(gen_random_uuid(),$1,$2,$3,$4,$5,$6)")
            .bind(calls[0]).bind(number).bind(at).bind(json!({"kind":"message","message":message}))
            .bind(inference).bind(number-1).execute(&mut *tx).await?;
    }
    sqlx::query(
        r#"INSERT INTO llm_call_events(id,call_id,sequence,created_at,payload)
           VALUES(gen_random_uuid(),$1,2,$3,'{"kind":"message","message":{"type":"text","content":"Recent"}}'),
                 (gen_random_uuid(),$2,2,$4,'{"kind":"message","message":{"type":"text","content":"Earlier"}}')"#
    ).bind(calls[7]).bind(calls[8]).bind(cutoff).bind(tool).execute(&mut *tx).await?;
    tx.commit().await?;

    let mut locked = pool.begin().await?;
    sqlx::query("SELECT id FROM llm_calls WHERE id=$1 FOR UPDATE")
        .bind(calls[9])
        .execute(&mut *locked)
        .await?;
    let mut db = pool.acquire().await?;
    // The historic call, the old error and cancellation are settled. The
    // other calls have incomplete evidence, recent activity or a live lock.
    assert_eq!(prune(&mut db, now).await?, 7);
    assert_eq!(prune(&mut db, now).await?, 0);
    locked.rollback().await?;
    assert_eq!(prune(&mut db, now).await?, 1);
    let remaining:Vec<Uuid>=sqlx::query_scalar(
        "SELECT call_id FROM llm_call_events WHERE call_id=ANY($1) ORDER BY array_position($1,call_id)"
    ).bind(&calls).fetch_all(&mut *db).await?;
    assert_eq!(remaining, calls[1..8]);
    let retained: bool = sqlx::query_scalar(
        "SELECT first_output_at=$2 AND updated_at=$3 AND deleted_at=$3 AND response_text='Answer'
            AND total_tokens=5 AND cost=0.75 AND
            (SELECT first_output_at=$3 FROM llm_calls WHERE id=$4) AND
            (SELECT first_output_at=$6 FROM llm_calls WHERE id=$5)
         FROM llm_calls WHERE id=$1",
    )
    .bind(calls[0])
    .bind(tool)
    .bind(old)
    .bind(calls[8])
    .bind(calls[7])
    .bind(cutoff)
    .fetch_one(&mut *db)
    .await?;
    assert!(retained);
    let store = InferenceStore::new(pool.clone());
    let batch = store
        .read_events(inference, attempts[0], 0, 10)
        .await
        .unwrap();
    assert_eq!(batch.state, InferenceState::Completed);
    assert_eq!(batch.events.len(), 1);
    assert_eq!(batch.events[0].sequence, 4);
    assert!(matches!(&batch.events[0].data,EventData::Result{result} if result==&receipt));

    // The durable receipt stays available across multiple bounded sweeps.
    sqlx::query(
        "INSERT INTO llm_call_events(id,call_id,sequence,created_at,payload)
        SELECT gen_random_uuid(),$1,n,$2,'{}' FROM generate_series(1,5001) n",
    )
    .bind(calls[0])
    .bind(old)
    .execute(&mut *db)
    .await?;
    assert_eq!(prune(&mut db, now).await?, 5000);
    assert_eq!(prune(&mut db, now).await?, 1);
    assert_eq!(prune(&mut db, now).await?, 0);

    // The compact request and result are replay evidence after the public
    // stream expires. The same completed call was eligible immediately above.
    sqlx::query("UPDATE llm_inferences SET request=$2 WHERE id=$1")
        .bind(inference)
        .bind(json!({"run_file":"a".repeat(64)}))
        .execute(&mut *db)
        .await?;
    for (number, kind) in [(1, "request"), (2, "result")] {
        sqlx::query(
            "INSERT INTO llm_call_events(id,call_id,sequence,created_at,payload,inference_id,inference_sequence)
             VALUES(gen_random_uuid(),$1,$2,$3,$4,$5,$2)",
        )
        .bind(calls[0])
        .bind(number)
        .bind(old)
        .bind(if number == 1 {
            json!({"kind":kind,"request":{"run_file":"a".repeat(64)}})
        } else {
            json!({"kind":kind})
        })
        .bind(inference)
        .execute(&mut *db)
        .await?;
    }
    assert_eq!(prune(&mut db, now).await?, 0);
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM llm_call_events WHERE call_id=$1")
            .bind(calls[0])
            .fetch_one(&mut *db)
            .await?,
        2
    );
    sqlx::query("DELETE FROM llm_calls WHERE id=ANY($1)")
        .bind(&calls)
        .execute(&mut *db)
        .await?;
    sqlx::query("DELETE FROM llm_inference_attempts WHERE inference_id=$1")
        .bind(inference)
        .execute(&mut *db)
        .await?;
    sqlx::query("DELETE FROM llm_inferences WHERE id=$1")
        .bind(inference)
        .execute(&mut *db)
        .await?;
    Ok(())
}
