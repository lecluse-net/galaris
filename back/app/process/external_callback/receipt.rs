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
include!("../tests/external_callback/receipt/cases.rs");
