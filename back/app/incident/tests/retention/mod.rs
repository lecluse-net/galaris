use chrono::Duration as ChronoDuration;
use serde_json::{Value, json};
use sqlx::{postgres::PgPoolOptions, types::Json};
use uuid::Uuid;

use super::*;
use crate::app::incident::{FailureEvent, record};

#[tokio::test]
#[ignore = "requires disposable PostgreSQL after DbAdmin"]
async fn postgres_incident_trace_retention_is_opt_in_bounded_and_preserves_audit_links() {
    let url = std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL").unwrap();
    let pool = PgPoolOptions::new()
        .max_connections(2)
        .connect(&url)
        .await
        .unwrap();
    let database: String = sqlx::query_scalar("SELECT current_database()")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(database, "rust_test");
    let mut tx = pool.begin().await.unwrap();
    let mut ids = Vec::new();
    let run = Uuid::new_v4();
    let old = Utc::now() - ChronoDuration::days(60);
    for (index, recovered_at, trace_date) in [
        (0, Some(old), old),
        (1, Some(old), old + ChronoDuration::days(1)),
        (2, None, old),
        (3, Some(old), Utc::now()),
    ] {
        let id = record(
            &mut tx,
            FailureEvent {
                run_uuid: Some(run),
                idempotency_key: &format!("retention:{run}:{index}"),
                error_message: "Synthetic journal retention",
                causal_incident_id: ids.first().copied(),
                trace: json!({"auth_token":"synthetic"})
                    .as_object()
                    .unwrap()
                    .clone(),
                ..Default::default()
            },
        )
        .await
        .unwrap();
        ids.push(id);
        sqlx::query("UPDATE public.failure_incidents SET recovered_at=$2 WHERE id=$1")
            .bind(id)
            .bind(recovered_at)
            .execute(&mut *tx)
            .await
            .unwrap();
        sqlx::query("UPDATE public.failure_incident_traces SET created_at=$2 WHERE incident_id=$1")
            .bind(id)
            .bind(trace_date)
            .execute(&mut *tx)
            .await
            .unwrap();
    }
    let fingerprints: Vec<String> = sqlx::query_scalar(
        "SELECT content_hash FROM public.failure_incident_traces
         WHERE incident_id=ANY($1) ORDER BY incident_id",
    )
    .bind(&ids)
    .fetch_all(&mut *tx)
    .await
    .unwrap();
    assert_eq!(prune(&mut tx, 0, 500, false).await.unwrap(), 0);
    assert_eq!(prune(&mut tx, 30, 500, true).await.unwrap(), 2);
    assert_eq!(prune(&mut tx, 30, 1, false).await.unwrap(), 1);
    let expiry: (Json<Value>, Json<Vec<String>>, Json<Vec<String>>, i32) = sqlx::query_as(
        "SELECT payload,redacted_fields,truncated_fields,byte_size FROM public.failure_incident_traces
         WHERE incident_id=$1",
    ).bind(ids[0]).fetch_one(&mut *tx).await.unwrap();
    let (Json(payload), Json(redacted), Json(truncated), bytes) = expiry;
    assert_eq!(payload, json!({"retention":"expired"}));
    assert_eq!(redacted, ["$.auth_token"]);
    assert_eq!(truncated, ["$ (retention)"]);
    assert_eq!(bytes, 0);
    assert_eq!(prune(&mut tx, 30, 500, false).await.unwrap(), 1);
    assert_eq!(prune(&mut tx, 30, 500, false).await.unwrap(), 0);
    let preserved: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM public.failure_incident_traces WHERE incident_id=ANY($1) AND byte_size>0",
    ).bind(&ids[2..]).fetch_one(&mut *tx).await.unwrap();
    assert_eq!(preserved, 2);
    let hashes: Vec<String> = sqlx::query_scalar(
        "SELECT content_hash FROM public.failure_incident_traces
         WHERE incident_id=ANY($1) ORDER BY incident_id",
    )
    .bind(&ids)
    .fetch_all(&mut *tx)
    .await
    .unwrap();
    assert_eq!(hashes, fingerprints);
    let parent: Option<Uuid> =
        sqlx::query_scalar("SELECT causal_incident_id FROM public.failure_incidents WHERE id=$1")
            .bind(ids[1])
            .fetch_one(&mut *tx)
            .await
            .unwrap();
    assert_eq!(parent, Some(ids[0]));
    tx.rollback().await.unwrap();
}
