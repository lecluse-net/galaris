//! Human-owned live Lab campaigns use the same Process admission and current
//! definition visibility as an interactive launch. Lab owns the transaction.
use std::sync::LazyLock;

use axum::http::{HeaderMap, StatusCode};
use serde_json::Value;
use sqlx::{Postgres, Transaction};
use uuid::Uuid;

use super::{internal_metrics, native_launch, run_access};
use crate::core::{authorize, http::ApiError, user::Actor};

pub(crate) async fn launch_lab_case(
    tx: &mut Transaction<'_, Postgres>,
    actor: &Actor,
    agent: i32,
    code: &str,
    case: &Value,
) -> Result<Uuid, ApiError> {
    let invalid = || {
        ApiError::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            "Invalid live Process case",
        )
    };
    let id = case["id"]
        .as_str()
        .and_then(|value| Uuid::parse_str(value).ok())
        .ok_or_else(invalid)?;
    let input = case["input"].as_object().ok_or_else(invalid)?;
    if input.len() > 500
        || case
            .get("files")
            .is_some_and(|files| !files.as_array().is_some_and(Vec::is_empty))
        || case.get("responses").is_some_and(|responses| {
            !responses
                .as_object()
                .is_some_and(|object| object.is_empty())
        })
        || !case["simulation_context"].is_null()
    {
        return Err(invalid());
    }
    let (definition, row, archived) =
        native_launch::authorize_launch(tx, actor, &HeaderMap::new(), code, agent).await?;
    let key = format!("lab-process-case:{id}");
    let receipt = native_launch::admit(
        tx,
        actor,
        agent,
        definition,
        row,
        input,
        Some(&key),
        None,
        None,
        archived,
    )
    .await?;
    Ok(receipt.id)
}

// Evaluate run visibility, the snapshot and accounting in one statement. The
// scheduler only consumes the status until the run actually reaches a terminal
// state, so avoid traversing its descendants on each poll.
static EVIDENCE: LazyLock<String> = LazyLock::new(|| {
    run_access::visible_run_projection(
        "CASE WHEN r.status IN ('success','error','cancelled') THEN jsonb_build_object(
            'id',r.id,'status',r.status,'output',r.output,'error',r.error_message,
            'definition_revision',r.launch_snapshot#>'{definition,revision}',
            'data',r.data,'data_uri','galaris://processes/runs/'||r.id::text||'/data',
            'duration_seconds',extract(epoch FROM r.finished_at-r.started_at),
            'metrics',(/* accounting */))
         ELSE jsonb_build_object('id',r.id,'status',r.status) END",
        "",
        "r.id=$1 AND r.engine_code='galaris' AND r.launcher_agent_id=$6",
    )
    .replace("/* accounting */", &internal_metrics::accounting_query())
});

pub(crate) async fn lab_run_evidence(
    tx: &mut Transaction<'_, Postgres>,
    actor: &Actor,
    agent: i32,
    run: Uuid,
) -> Result<Value, ApiError> {
    let global =
        authorize::lock_any(tx, actor.user.id, actor.role_id, &["AGENT_MANAGE_ALL"]).await?;
    let admin = authorize::lock_any(tx, actor.user.id, actor.role_id, &["PROCESS_ADMIN"]).await?;
    sqlx::query_scalar(EVIDENCE.as_str())
        .bind(run)
        .bind(actor.user.id)
        .bind(global)
        .bind(None::<i32>)
        .bind(admin)
        .bind(agent)
        .fetch_optional(&mut **tx)
        .await?
        .ok_or_else(|| ApiError::new(StatusCode::FORBIDDEN, "Run access denied"))
}

#[cfg(test)]
pub(crate) async fn advance_lab_run(pool: &sqlx::PgPool, run: Uuid) -> Result<bool, sqlx::Error> {
    super::scheduled_worker::step_selected(pool, None, Some(run)).await
}
