//! A terminal observation resolves the uncertainty of an already admitted
//! dispatch. No callback field selects the authorization to close.
use serde_json::json;
use sqlx::{FromRow, PgConnection};
use uuid::Uuid;

use crate::{
    app::services::deferred::{self, Outcome},
    core::{http::ApiError, params::crypto::Encryption},
};

#[derive(FromRow)]
struct Terminal {
    permit: Uuid,
    launcher_agent_id: i32,
    status: String,
    engine_run_id: Option<String>,
}

/// Invoke after the accepted transition, while the caller still owns the
/// locked run. Rollback must leave both the run and its permit retryable.
pub(in crate::app::process) async fn reconcile(
    db: &mut PgConnection,
    encryption: Option<&Encryption>,
    run_id: Uuid,
) -> Result<(), ApiError> {
    let Some(run) = sqlx::query_as::<_, Terminal>(
        "SELECT (launch_snapshot->>'authorization_permit')::uuid AS permit,
                launcher_agent_id,status,engine_run_id
         FROM public.process_runs
         WHERE id=$1 AND status IN ('success','error','cancelled')
           AND nullif(launch_snapshot->>'authorization_permit','') IS NOT NULL",
    )
    .bind(run_id)
    .fetch_optional(&mut *db)
    .await?
    else {
        return Ok(());
    };
    let outcome = if run.status == "success" {
        Outcome::Completed
    } else {
        Outcome::Failed
    };
    deferred::reconcile_dispatch_in(
        db,
        encryption,
        run.permit,
        run.launcher_agent_id,
        &json!({"process_run":run_id, "status":run.status, "remote_run":run.engine_run_id}),
        outcome,
    )
    .await
    .map_err(|error| match error {
        deferred::Error::Storage(db) => db.into(),
        deferred::Error::Closed | deferred::Error::InvalidSnapshot => ApiError::internal(),
    })
}

#[cfg(test)]
#[tokio::test]
#[ignore = "requires synchronized disposable PostgreSQL"]
async fn postgres_process_callback_reconciles_lost_dispatch_without_replacing_receipts() {
    use std::sync::Arc;

    use super::tests::{seed, send, serve};
    use crate::core::http::AppState;
    use serde_json::Value;
    use sqlx::PgPool;
    use tokio_util::sync::CancellationToken;

    let pool = PgPool::connect(&std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL").unwrap())
        .await
        .unwrap();
    assert_eq!(
        sqlx::query_scalar::<_, String>("SELECT current_database()")
            .fetch_one(&pool)
            .await
            .unwrap(),
        "rust_test"
    );
    let key = Arc::new(
        Encryption::from_master_key(Some("synthetic process callback receipt 01"), false).unwrap(),
    );
    let state = AppState {
        pool: pool.clone(),
        encryption: Some(key.clone()),
        secure_cookies: false,
        shutdown: CancellationToken::new(),
    };
    let app = serve(state.clone()).await;
    for (before, terminal, expected) in [
        ("outcome_unknown", "success", "completed"),
        ("executing", "error", "failed"),
        ("completed", "error", "completed"),
    ] {
        let run = seed(&pool).await;
        let original = key.encrypt(r#"{"accepted":true}"#);
        let permit = super::tests::seed_permit(&pool, run, before, &original).await;
        let mut event = json!({"event_id":"authoritative","status":terminal});
        if before != "completed" {
            let remote = format!("remote-{run}");
            let lost = before == "outcome_unknown";
            sqlx::query(
                "UPDATE public.process_runs SET status='unknown',engine_run_id=$2,
                   error_code=$3,error_message='Unconfirmed execution',
                   engine_metadata=$4 WHERE id=$1",
            )
            .bind(run)
            .bind((!lost).then_some(&remote))
            .bind(if lost {
                "authorization_outcome_unknown"
            } else {
                "observation_unavailable"
            })
            .bind(json!({"observation_degraded":true,"refresh_failures":4,
                "last_refresh_error":"timeout","next_refresh_at":"2030-01-01T00:00:00Z",
                "context":"preserve"}))
            .execute(&pool)
            .await
            .unwrap();
            event["engine_run_id"] = json!(remote);
        }
        if before == "executing" {
            // A callback cannot rebind the execution being observed or consume
            // the event ID needed by the genuine completion.
            let mut mismatch = event.clone();
            mismatch["engine_run_id"] = json!(format!("other-{run}"));
            mismatch["status"] = json!("success");
            mismatch["output"] = json!({"unexpected":true});
            assert_eq!(
                send(&app, run, mismatch).await.0,
                axum::http::StatusCode::CONFLICT
            );
            assert!(
                sqlx::query_scalar::<_, bool>(
                    "SELECT r.status='unknown' AND r.engine_run_id=$3 AND r.output IS NULL
                   AND r.error_code='observation_unavailable' AND a.status='executing'
                   AND NOT EXISTS(SELECT FROM public.process_run_events WHERE run_id=r.id)
                 FROM public.process_runs r JOIN public.service_action_authorizations a ON a.id=$2
                 WHERE r.id=$1"
                )
                .bind(run)
                .bind(permit)
                .bind(format!("remote-{run}"))
                .fetch_one(&pool)
                .await
                .unwrap()
            );
        }
        if before == "outcome_unknown" {
            // Even the first remote identifier must not be another run's.
            let other = seed(&pool).await;
            let mut collision = event.clone();
            collision["engine_run_id"] = json!(format!("remote-{other}"));
            sqlx::query("UPDATE public.process_runs SET engine_run_id=$2 WHERE id=$1")
                .bind(other)
                .bind(format!("remote-{other}"))
                .execute(&pool)
                .await
                .unwrap();
            assert_eq!(
                send(&app, run, collision).await.0,
                axum::http::StatusCode::CONFLICT
            );
            // A receipt that cannot be encrypted must not consume the event.
            let missing_key = serve(AppState {
                encryption: None,
                shutdown: CancellationToken::new(),
                ..state.clone()
            })
            .await;
            assert!(
                send(&missing_key, run, event.clone())
                    .await
                    .0
                    .is_server_error()
            );
            assert!(
                sqlx::query_scalar::<_, bool>(
                    "SELECT r.status='unknown' AND r.engine_run_id IS NULL
                       AND a.status='outcome_unknown' AND a.encrypted_arguments IS NOT NULL
                       AND NOT EXISTS(SELECT FROM public.process_run_events
                                      WHERE run_id=r.id AND event_id='authoritative')
                     FROM public.process_runs r JOIN public.service_action_authorizations a ON a.id=$2
                     WHERE r.id=$1"
                )
                .bind(run)
                .bind(permit)
                .fetch_one(&pool)
                .await
                .unwrap()
            );
        }
        if terminal == "error" {
            event["error"] = json!({"code":"oops","message":"failed"});
        }
        let receipt = || {
            sqlx::query_as::<_, (String, String, bool, Option<String>)>(
                "SELECT a.status,a.encrypted_receipt,
                        a.finished_at IS NOT NULL AND a.encrypted_arguments IS NULL,r.engine_run_id
                 FROM public.service_action_authorizations a
                 JOIN public.process_runs r ON r.id=$2 WHERE a.id=$1 AND r.status=$3",
            )
            .bind(permit)
            .bind(run)
            .bind(terminal)
            .fetch_one(&pool)
        };
        let (status, _) = send(&app, run, event.clone()).await;
        assert!(status.is_success(), "{status}");
        let saved = receipt().await.unwrap();
        assert_eq!(saved.0, expected);
        assert!(saved.2);
        if before != "completed" {
            assert_eq!(saved.3, Some(format!("remote-{run}")));
            let (code,message,metadata):(Option<String>,Option<String>,Value)=sqlx::query_as(
                "SELECT error_code,error_message,engine_metadata FROM public.process_runs WHERE id=$1"
            ).bind(run).fetch_one(&pool).await.unwrap();
            assert_eq!(code.as_deref(), (terminal == "error").then_some("oops"));
            assert_eq!(
                message.as_deref(),
                (terminal == "error").then_some("failed")
            );
            assert_eq!(metadata["context"], "preserve");
            assert_eq!(metadata["observation_degraded"], false);
            assert_eq!(metadata["refresh_failures"], 0);
            assert!(metadata["last_refresh_error"].is_null());
            assert!(metadata["next_refresh_at"].is_null());
        }
        if before == "completed" {
            assert_eq!(saved.1, original);
        } else {
            assert_eq!(
                serde_json::from_str::<Value>(&key.decrypt(&saved.1).unwrap()).unwrap(),
                json!({"process_run":run, "status":terminal, "remote_run":saved.3})
            );
        }
        assert!(send(&app, run, event).await.0.is_success());
        assert_eq!(receipt().await.unwrap(), saved);
    }
}
