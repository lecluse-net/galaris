//! Control only Process runs for which the local worker owns the entire marking.
use super::*;
use crate::app::process::{
    execution_plan::Plan, run_router, scheduled_admission::PROFILE, scheduled_control,
};

pub(super) async fn snapshot(
    tx: &mut Tx<'_>,
    agent: i32,
    level: &str,
    op: Change,
    args: &Value,
) -> Result<Value, InferenceError> {
    let id = run_id(&args["run_id"])?;
    let (definition,launcher,graph,state):(i32,Option<i32>,Value,Value)=sqlx::query_as(
        "SELECT process_id,launcher_agent_id,coalesce(launch_snapshot#>'{definition,graph}','null'::jsonb),
            jsonb_build_object('status',status,'updated_at',updated_at,'revision',engine_metadata#>'{native,debugger_revision}',
            'paused',engine_metadata#>'{native,paused}','plan',encode(sha256(convert_to(launch_snapshot::text,'UTF8')),'hex'))
         FROM public.process_runs WHERE id=$1 AND deleted_at IS NULL AND engine_code='galaris'
           AND (launch_snapshot->>'calendar_dispatch_runtime'='rust' OR launch_snapshot->>'mcp_dispatch_runtime'='rust')
           AND engine_metadata#>>'{native,execution_profile}'=$2 FOR UPDATE NOWAIT")
        .bind(id).bind(PROFILE).fetch_optional(&mut **tx).await.map_err(database)?.ok_or(DENIED)?;
    if Plan::from_frozen(&graph).or_else(||Plan::mixed(&graph))
        .filter(|p| p.is_local() || p.managed_tasks())
        .is_none()
    {
        return Err(DENIED);
    }
    let (owner, version): (Option<i32>, i32) = sqlx::query_as(
        "SELECT agent_id,lock_version FROM public.process_definitions
         WHERE id=$1 AND deleted_at IS NULL AND code IS NOT NULL FOR SHARE NOWAIT",
    )
    .bind(definition)
    .fetch_optional(&mut **tx)
    .await
    .map_err(database)?
    .ok_or(DENIED)?;
    if op == Change::AdminCancel {
        match level {
            "all" => {}
            "team" => {
                let target = launcher.ok_or(DENIED)?;
                if target != agent {
                    crate::app::agent::directory::management::lock_shared_team(tx, agent, target)
                        .await?;
                }
            }
            "personal" if launcher == Some(agent) && owner == Some(agent) => {}
            _ => return Err(DENIED),
        }
    } else if owner != Some(agent) {
        return Err(DENIED);
    }
    let eligible = matches!(state["status"].as_str(), Some("queued" | "running"));
    Ok(
        json!({"eligible":eligible,"state":state,"id":id,"agent":agent,"launcher":launcher,"level":level,
      "definition":definition,"version":version,"owner":owner}),
    )
}

pub(super) async fn apply(
    tx: &mut Tx<'_>,
    op: Change,
    args: &Value,
    before: &Value,
) -> Result<Value, InferenceError> {
    let id = run_id(&args["run_id"])?;
    let result = scheduled_control::delegated(tx, id, (op == Change::Control).then_some(args))
        .await
        .map_err(|e| {
            if e.status().is_server_error() {
                InferenceError::Storage
            } else {
                DENIED
            }
        })?;
    if op == Change::AdminCancel {
        let agent = integer(&before["agent"])?;
        let ids = if before["launcher"].is_null() {
            None
        } else {
            Some(vec![integer(&before["launcher"])?])
        };
        return run_router::catalogue::query(
            tx,
            agent,
            before["level"] == "personal",
            ids,
            None,
            Some(id),
            args,
        )
        .await;
    }
    Ok(result)
}
