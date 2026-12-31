use serde_json::{Value, json};
use sqlx::{PgPool, postgres::PgPoolOptions};

use super::*;
use crate::app::inference::store::journal::{AIResult, CallAccounting, finish_call_in};

#[tokio::test]
#[ignore = "requires disposable PostgreSQL after DbAdmin"]
async fn postgres_incident_capture_from_failed_physical_call_cannot_undo_its_outcome() {
    let url = std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL").unwrap();
    let pool = PgPoolOptions::new()
        .max_connections(4)
        .connect(&url)
        .await
        .unwrap();
    let database: String = sqlx::query_scalar("SELECT current_database()")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(database, "rust_test");
    let call = seed_call(&pool).await;
    let mut tx = pool.begin().await.unwrap();
    sqlx::query("UPDATE public.llm_calls SET raw_response=$2,system_prompt=repeat('z',200001),
        request_messages=jsonb_set(request_messages,'{0,content}',to_jsonb(repeat('m',1000001))),
        tool_calls=jsonb_build_array(jsonb_build_object('content', repeat('t',1000001),'token','synthetic-private')) WHERE id=$1")
        .bind(call)
        .bind(r#"{"api_key":"synthetic-key","info":"Synthetic provider rejected request"}"#)
        .execute(&mut *tx)
        .await
        .unwrap();
    sqlx::query("SET LOCAL lock_timeout='2s'")
        .execute(&mut *tx)
        .await
        .unwrap();
    finish_call_in(
        &mut tx,
        None,
        call,
        &result(),
        CallAccounting::default(),
        false,
    )
    .await
    .unwrap();
    let timeout: String = sqlx::query_scalar("SELECT current_setting('lock_timeout')")
        .fetch_one(&mut *tx)
        .await
        .unwrap();
    assert_eq!(
        timeout, "2s",
        "capture must not alter limits on the caller transaction"
    );
    // A replay of this correlation must not append a second incident.
    capture_failure(&mut tx, call).await;
    tx.commit().await.unwrap();
    check_outcome(&pool, call, "failed").await;
    let diagnostic: (String, Value, i32) = sqlx::query_as(
        "SELECT i.category,t.payload,p.occurrence_count
         FROM public.failure_incidents i
         JOIN public.failure_incident_traces t ON t.incident_id=i.id
         JOIN public.failure_patterns p ON p.id=i.pattern_id WHERE i.llm_call_id=$1",
    )
    .bind(call)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(diagnostic.0, "unavailable");
    assert_eq!(diagnostic.2, 1);
    assert_eq!(diagnostic.1["llm_call"]["prompt"], "Synthetic user prompt");
    assert_eq!(
        diagnostic.1["llm_call"]["request_messages"][0]["authorization"],
        "[REDACTED]"
    );
    let snapshot = &diagnostic.1["llm_call"];
    assert_eq!(snapshot["payload_truncated"], false);
    assert_eq!(
        snapshot["system_prompt"].as_str().map(str::len),
        Some(200_001)
    );
    assert_eq!(
        snapshot["request_messages"][0]["content"]
            .as_str()
            .map(str::len),
        Some(1_000_001)
    );
    assert_eq!(
        snapshot["tool_calls"][0]["content"].as_str().map(str::len),
        Some(1_000_001)
    );
    assert_eq!(snapshot["tool_calls"][0]["token"], "[REDACTED]");
    let raw = diagnostic.1["llm_call"]["raw_response"].as_str().unwrap();
    assert!(!raw.contains("synthetic-key"));
    assert!(raw.contains("Synthetic provider rejected request"));

    // Hold the real conflicting lock. The incident write must leave its own
    // savepoint on the lock conflict, while the result and permit
    // changes still commit on the live inference transaction.
    let blocked_call = seed_call(&pool).await;
    let mut journal_lock = pool.begin().await.unwrap();
    sqlx::query("LOCK TABLE public.failure_patterns IN SHARE ROW EXCLUSIVE MODE")
        .execute(&mut *journal_lock)
        .await
        .unwrap();
    let mut tx = pool.begin().await.unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        finish_call_in(
            &mut tx,
            None,
            blocked_call,
            &result(),
            CallAccounting::default(),
            false,
        )
        .await
        .unwrap();
        tx.commit().await.unwrap();
    })
    .await
    .expect("journal lock must not block inference finalization");
    journal_lock.rollback().await.unwrap();
    check_outcome(&pool, blocked_call, "failed").await;

    let unconfigured = seed_call(&pool).await;
    let mut invalid = result();
    invalid.fail(crate::app::inference::contracts::InferenceError::ModelNotFound);
    let mut tx = pool.begin().await.unwrap();
    finish_call_in(&mut tx, None, unconfigured, &invalid, CallAccounting::default(), false)
        .await.unwrap();
    tx.commit().await.unwrap();
    check_outcome(&pool, unconfigured, "failed").await;

    let cancelled = seed_call(&pool).await;
    let mut tx = pool.begin().await.unwrap();
    finish_call_in(
        &mut tx,
        None,
        cancelled,
        &result(),
        CallAccounting::default(),
        true,
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();
    check_outcome(&pool, cancelled, "cancelled").await;
    let absent: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM public.failure_incidents WHERE llm_call_id=ANY($1)",
    )
    .bind(&[blocked_call, cancelled, unconfigured][..])
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(absent, 0);
    let pattern: Uuid = sqlx::query_scalar(
        "DELETE FROM public.failure_incidents WHERE llm_call_id=$1 RETURNING pattern_id",
    )
    .bind(call)
    .fetch_one(&pool)
    .await
    .unwrap();
    sqlx::query("DELETE FROM public.failure_patterns WHERE id=$1")
        .bind(pattern)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("DELETE FROM public.llm_calls WHERE id=ANY($1)")
        .bind(&[call, blocked_call, cancelled, unconfigured][..])
        .execute(&pool)
        .await
        .unwrap();
}

fn result() -> AIResult {
    serde_json::from_value(json!({
        "prompt":"Synthetic user prompt",
        "success":false,
        "metadata":{"error":"LLMCallError: provider unavailable"}
    }))
    .unwrap()
}

async fn seed_call(pool: &PgPool) -> Uuid {
    let id = Uuid::new_v4();
    let mut tx = pool.begin().await.unwrap();
    sqlx::query(
        "INSERT INTO public.llm_calls
           (id,provider_name,provider_code,requested_model,effective_model,status,stream,
            request_messages,prompt,system_prompt,response_text,reasoning,tool_calls,usage,
            input_tokens,output_tokens,total_tokens,cache_read_tokens,cache_write_tokens,
            reasoning_tokens,started_at,duration,created_at,updated_at,agent_run_id)
         VALUES($1,'Synthetic provider','synth-incident','synthetic','synthetic','running',false,
                $2,'Synthetic user prompt','Synthetic system prompt','','','[]','{}',
                0,0,0,0,0,0,now(),0,now(),now(),$3)"
    ).bind(id).bind(json!([{"role":"user","content":"Synthetic user prompt","authorization":"synthetic-authorization"}]))
        .bind(Uuid::new_v4()).execute(&mut *tx).await.unwrap();
    sqlx::query(
        "INSERT INTO public.llm_call_events(id,call_id,sequence,payload,created_at)
                 VALUES ($1,$2,1,'{\"kind\":\"request\"}',now())",
    )
    .bind(Uuid::new_v4())
    .bind(id)
    .execute(&mut *tx)
    .await
    .unwrap();
    let provider: i32 =
        sqlx::query_scalar("SELECT id FROM public.llm_providers ORDER BY id LIMIT 1")
            .fetch_one(&mut *tx)
            .await
            .unwrap();
    sqlx::query(
        "INSERT INTO public.llm_provider_permits(call_id,provider_id,priority,expires_at)
                 VALUES($1,$2,0,now()+interval '10 minutes')",
    )
    .bind(id)
    .bind(provider)
    .execute(&mut *tx)
    .await
    .unwrap();
    tx.commit().await.unwrap();
    id
}

async fn check_outcome(pool: &PgPool, call: Uuid, expected_status: &str) {
    let row: (String, i64, i64) = sqlx::query_as("SELECT status,
        (SELECT count(*) FROM public.llm_call_events WHERE call_id=$1 AND payload->>'kind'='result'),
        (SELECT count(*) FROM public.llm_provider_permits WHERE call_id=$1)
        FROM public.llm_calls WHERE id=$1").bind(call).fetch_one(pool).await.unwrap();
    assert_eq!(row, (expected_status.to_owned(), 1, 0));
}
