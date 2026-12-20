use serde_json::json;
use sqlx::{PgPool, postgres::PgPoolOptions};

use super::*;

#[tokio::test]
#[ignore = "requires disposable PostgreSQL after DbAdmin"]
async fn postgres_incident_capture_keeps_one_durable_occurrence_and_reopens_a_resolved_pattern() {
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
    let run = Uuid::new_v4();
    let marker = run.simple().to_string().chars().take(8).collect::<String>();
    let key = format!("tool-call:{run}:synthetic");
    let event = |retry_limit, trace: Value| FailureEvent {
        idempotency_key: &key,
        run_uuid: Some(run),
        tool_call_external_id: Some("synthetic"),
        kind: Kind::Tool,
        error_type: &marker,
        error_message: "Invalid argument, Bearer synthetic-error-secret",
        retry_limit,
        trace: trace.as_object().unwrap().clone(),
        ..Default::default()
    };
    let (a, b) = tokio::join!(
        record_once(
            &pool,
            event(None, json!({"request":{"authorization":"synthetic-auth"}}))
        ),
        record_once(&pool, event(Some(3), json!({"followup":"no credential"}))),
    );
    assert_eq!(a, b);
    let legacy_key = format!("native-tool:{run}:synthetic");
    let from_native = record_once(
        &pool,
        FailureEvent {
            idempotency_key: &legacy_key,
            ..event(None, json!({}))
        },
    )
    .await;
    assert_eq!(from_native, a);

    // Replays with already known fields must leave both tuple versions alone.
    let versions = || {
        sqlx::query_as::<_, (String, String)>(
            "SELECT i.xmin::text,t.xmin::text FROM public.failure_incidents i
             JOIN public.failure_incident_traces t ON t.incident_id=i.id WHERE i.id=$1",
        )
        .bind(a)
        .fetch_one(&pool)
    };
    let before = versions().await.unwrap();
    let replay = record_once(
        &pool,
        event(Some(8), json!({"request":"discarded", "followup":"discarded"})),
    )
    .await;
    assert_eq!(a, replay);
    assert_eq!(versions().await.unwrap(), before);
    let row: (Uuid, i32, Json<Value>, Json<Vec<String>>, String) = sqlx::query_as(
        "SELECT i.pattern_id, i.retry_limit, t.payload, t.redacted_fields, i.error_message
         FROM public.failure_incidents i JOIN public.failure_incident_traces t ON t.incident_id=i.id
         WHERE i.id=$1",
    )
    .bind(a)
    .fetch_one(&pool)
    .await
    .unwrap();
    let (pattern, retry_limit, Json(payload), Json(redacted), message) = row;
    assert_eq!(retry_limit, 3);
    assert_eq!(payload["request"]["authorization"], "[REDACTED]");
    assert_eq!(payload["followup"], "no credential");
    assert_eq!(redacted, ["$.request.authorization"]);
    assert!(!message.contains("synthetic-error-secret"));
    let pattern_row: (String, i32, i32) = sqlx::query_as(
        "SELECT category,fingerprint_version,occurrence_count FROM public.failure_patterns WHERE id=$1",
    ).bind(pattern).fetch_one(&pool).await.unwrap();
    assert_eq!(pattern_row, ("validation".into(), 2, 1));

    sqlx::query(
        "UPDATE public.failure_patterns SET status='resolved',resolved_at=now(),
                 regression_test='synthetic regression' WHERE id=$1",
    )
    .bind(pattern)
    .execute(&pool)
    .await
    .unwrap();
    let next_key = format!("tool-call:{run}:another");
    let another = record_once(
        &pool,
        FailureEvent {
            idempotency_key: &next_key,
            ..event(None, json!({}))
        },
    )
    .await;
    assert_ne!(another, a);
    let pattern_row: (String, Option<DateTime<Utc>>, i32, String) = sqlx::query_as(
        "SELECT status,resolved_at,occurrence_count,regression_test FROM public.failure_patterns WHERE id=$1",
    ).bind(pattern).fetch_one(&pool).await.unwrap();
    assert_eq!(
        pattern_row,
        ("regression".into(), None, 2, "synthetic regression".into())
    );

    let mut tx = pool.begin().await.unwrap();
    assert_eq!(mark_run_recovered(&mut tx, run).await.unwrap(), 2);
    assert_eq!(mark_run_recovered(&mut tx, run).await.unwrap(), 0);
    tx.commit().await.unwrap();
    let recovered: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM public.failure_incidents WHERE run_uuid=$1 AND recovered_at IS NOT NULL",
    ).bind(run).fetch_one(&pool).await.unwrap();
    assert_eq!(recovered, 2);
    sqlx::query("DELETE FROM public.failure_incidents WHERE run_uuid=$1")
        .bind(run)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("DELETE FROM public.failure_patterns WHERE id=$1")
        .bind(pattern)
        .execute(&pool)
        .await
        .unwrap();
}

async fn record_once(pool: &PgPool, event: FailureEvent<'_>) -> Uuid {
    let mut tx = pool.begin().await.unwrap();
    let id = record(&mut tx, event).await.unwrap();
    tx.commit().await.unwrap();
    id
}
