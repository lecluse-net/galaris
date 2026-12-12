//! Derive a report solely from the visible Process projection. No callback
//! credential, raw snapshot, request body or private provenance is an input.
use super::*;
use crate::app::process::run_router::catalogue;
use sha2::{Digest, Sha256};
use std::collections::BTreeSet;

async fn detail(
    tx: &mut Tx<'_>,
    agent: i32,
    level: &str,
    op: Change,
    id: Uuid,
) -> Result<(Value, Value), InferenceError> {
    // Active remote runs need the engine protocol. Do not silently substitute
    // stale database contents. The native worker owns its paused/queued states.
    let (launcher,engine,previous):(i32,String,Option<Value>)=sqlx::query_as(
        "SELECT launcher_agent_id,engine_code,analysis FROM public.process_runs
         WHERE id=$1 AND deleted_at IS NULL AND await_work_id IS NULL
           AND engine_code IN ('galaris','n8n','fake') AND
           (status IN ('success','error','cancelled') OR (engine_code='galaris' AND $2
               AND (launch_snapshot->>'mcp_dispatch_runtime'='rust' OR launch_snapshot->>'calendar_dispatch_runtime'='rust')
               AND ((status='queued' AND engine_run_id IS NULL) OR engine_metadata#>>'{native,paused}'='true')))
         FOR UPDATE NOWAIT").bind(id).bind(op==Change::Refresh)
       .fetch_optional(&mut **tx).await.map_err(database)?.ok_or(DENIED)?;
    let owner = op == Change::Analyze;
    if !owner || engine != "galaris" && launcher != agent {
        match level {
            "all" => {}
            "team" => {
                if launcher != agent {
                    crate::app::agent::directory::management::lock_shared_team(tx, agent, launcher)
                        .await?;
                }
            }
            "personal" if launcher == agent => {}
            _ => return Err(DENIED),
        }
    }
    let report = catalogue::query(
        tx,
        agent,
        owner || level == "personal",
        Some(vec![launcher]),
        None,
        Some(id),
        &json!({"refresh_if_stale":false}),
    )
    .await?;
    if report.to_string().len() > 900_000 {
        return Err(DENIED);
    }
    let signature = format!(
        "{:x}",
        Sha256::digest(
            serde_json::to_vec(&(&report, previous)).map_err(|_| InferenceError::Storage)?
        )
    );
    Ok((
        report,
        json!({"eligible":true,"id":id,"launcher":launcher,"agent":agent,"level":level,"signature":signature}),
    ))
}

pub(super) async fn snapshot(
    tx: &mut Tx<'_>,
    agent: i32,
    level: &str,
    op: Change,
    args: &Value,
) -> Result<Value, InferenceError> {
    Ok(detail(tx, agent, level, op, run_id(&args["run_id"])?)
        .await?
        .1)
}

pub(super) async fn apply(
    tx: &mut Tx<'_>,
    op: Change,
    args: &Value,
    before: &Value,
) -> Result<Value, InferenceError> {
    let id = run_id(&args["run_id"])?;
    let (mut data, current) = detail(
        tx,
        integer(&before["agent"])?,
        before["level"].as_str().ok_or(DENIED)?,
        op,
        id,
    )
    .await?;
    if &current != before {
        return Err(DENIED);
    }
    if op == Change::Refresh {
        for field in ["events", "work_ids", "llm_calls"] {
            data.as_object_mut().ok_or(DENIED)?.remove(field);
        }
        return Ok(data);
    }
    let mut failed = BTreeSet::new();
    let mut agents = Vec::new();
    for event in data["events"].as_array().ok_or(DENIED)? {
        let p = &event["payload"];
        let error = &p["error"];
        if let Some(node) = p["node_name"]
            .as_str()
            .or_else(|| error["node_name"].as_str())
            .filter(|v| !v.is_empty())
            && (p["status"] == "error"
                || error.as_object().is_some_and(|obj| !obj.is_empty())
                || event["event_type"]
                    .as_str()
                    .is_some_and(|e| e.ends_with("failed")))
        {
            failed.insert(node);
        }
        if event["event_type"] == "agent.called" {
            agents.push(p)
        }
    }
    let calls:Vec<Value>=data["llm_calls"].as_array().ok_or(DENIED)?.iter().map(|call|json!({
       "id":call["id"],"model":call["requested_model"],"status":call["status"],"duration":call["duration"],"error":call["error"]
    })).collect();
    let duration:Option<f64>=sqlx::query_scalar("SELECT CASE WHEN started_at IS NOT NULL THEN greatest(0,extract(epoch FROM coalesce(finished_at,statement_timestamp())-started_at))::float8 END FROM public.process_runs WHERE id=$1")
        .bind(id).fetch_one(&mut **tx).await.map_err(database)?;
    let mut recommendations = Vec::new();
    if data["status"] == "error" {
        recommendations.push("Check the configuration and input data before retrying.");
        if matches!(
            data["error_code"].as_str(),
            Some("engine_unreachable" | "unauthorized" | "not_found")
        ) {
            recommendations.push("Check the process engine availability and credentials.");
        }
    }
    let report = json!({"run_id":id,"success":data["status"]=="success","status":data["status"],"summary":data["summary"],
        "duration_seconds":duration,"failed_steps":failed,"agent_calls":agents,"llm_calls":calls,"recommendations":recommendations});
    sqlx::query(
        "UPDATE public.process_runs SET analysis=$2,updated_at=clock_timestamp() WHERE id=$1",
    )
    .bind(id)
    .bind(&report)
    .execute(&mut **tx)
    .await
    .map_err(database)?;
    Ok(report)
}
