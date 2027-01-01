use crate::{
    app::process::{external_callback, capabilities::work},
    core::{http::ApiError, params},
};
use axum::http::StatusCode;
use sqlx::{Postgres, Transaction};
use uuid::Uuid;

const TIMEOUT: &str = "PROCESS_WAIT_MAX_SECONDS";

/// Share the admission transaction so a fast callback sees the run and its
/// wait together. A replay can request a wait after the run has finished.
pub(in crate::app::process) async fn ensure(
    tx: &mut Transaction<'_, Postgres>,
    run: Uuid,
    agent: i32,
    label: &str,
) -> Result<(), ApiError> {
    let (parent, child, external) = sqlx::query_as::<_, (Option<Uuid>, Option<Uuid>, bool)>(
        "SELECT work_id,await_work_id,engine_code='n8n' FROM public.process_runs
         WHERE id=$1 AND launcher_agent_id=$2 AND deleted_at IS NULL
           AND (engine_code='n8n' OR (engine_code='galaris' AND launch_snapshot->>'mcp_dispatch_runtime'='rust'))
         FOR UPDATE",
    )
    .bind(run)
    .bind(agent)
    .fetch_optional(&mut **tx)
    .await?
    .ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, "Run not found."))?;
    if let (Some(parent), None) = (parent, child) {
        // PROCESS_WAIT_MAX_SECONDS belongs to external engine requests.
        // A native Process can remain open while waiting for a human.
        let timeout = if external {
            let value = params::stored_value_in(&mut **tx, TIMEOUT).await?;
            Some(
                params::normalized_runtime_value(TIMEOUT, value.as_deref())
                    .and_then(|v| v.parse().ok())
                    .ok_or_else(ApiError::internal)?,
            )
        } else {
            None
        };
        let child = work::WAIT.emit((&mut *tx, parent, agent, run, label, timeout)).await.map_err(|_| ApiError::internal())?
            .map_err(|error| match error {
                work::LaunchError::Storage(error) => ApiError::from(error),
                work::LaunchError::NotFound => {
                    ApiError::new(StatusCode::NOT_FOUND, "Work not found.")
                }
                _ => ApiError::new(StatusCode::CONFLICT, "Work cannot accept a process wait."),
            })?;
        sqlx::query(
            "UPDATE public.process_runs
             SET await_work_id=$2,await_resolved_at=NULL,updated_at=clock_timestamp() WHERE id=$1",
        )
        .bind(run)
        .bind(child)
        .execute(&mut **tx)
        .await?;
    }
    external_callback::resolve(tx, run).await?;
    Ok(())
}

#[cfg(all(test, galaris_server))]
#[path = "../tests/external_admission/wait/mod.rs"]
mod tests;
