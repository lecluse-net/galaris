//! Administrative assignments only. A native BPMN definition can be
//! archived, never replaced with an external workflow.
use crate::app::process::persistence::mcp as statements;
mod analysis;
mod controls;
mod definitions;
mod delete;
pub mod discovery;
mod retry;
mod sharing;
mod signal;
mod start;
use super::*;
use uuid::Uuid;

fn database(error: sqlx::Error) -> CapabilityError {
    match error.as_database_error().and_then(|e| e.code()).as_deref() {
        Some("55P03" | "23505") => DENIED,
        _ => CapabilityError::Storage,
    }
}
pub async fn snapshot(
    tx: &mut Tx<'_>,
    agent: i32,
    level: &str,
    op: Change,
    args: &Value,
    operation: Uuid,
    encryption: Option<&crate::core::crypto::Encryption>,
) -> Result<Value, CapabilityError> {
    if op==Change::Signal{return Box::pin(signal::snapshot(tx,agent,args)).await;}
    if op == Change::Sync {
        return Err(DENIED);
    }
    if op == Change::DeleteRun {
        return delete::snapshot(tx, level, args).await;
    }
    if matches!(op, Change::Retry | Change::AdminRetry) {
        return retry::snapshot(tx, agent, level, op, args, operation, encryption).await;
    }
    if matches!(op, Change::Analyze | Change::AdminAnalyze | Change::Refresh) {
        return analysis::snapshot(tx, agent, level, op, args).await;
    }
    if op.launch() {
        return start::snapshot(tx, agent, level, op, args, encryption).await;
    }
    if op.run() {
        return controls::snapshot(tx, agent, level, op, args).await;
    }
    if op == Change::Share {
        return sharing::snapshot(tx, agent, args).await;
    }
    if op.owner() {
        return definitions::snapshot(tx, agent, level, op, args).await;
    }
    for key in ["workflow_id", "label"] {
        if let Some(value) = args[key].as_str()
            && (value.is_empty() || value.chars().count() > 255)
        {
            return Err(INVALID);
        }
    }
    if args["clear_description"] == true && !args["description"].is_null() {
        return Err(INVALID);
    }
    let global = level == "all";
    if (op == Change::Create || !args["workflow_id"].is_null() || !args["service_code"].is_null())
        && !global
    {
        return Err(DENIED);
    }
    if op == Change::Edit
        && args["clear_description"] != true
        && [
            "label",
            "agent_id",
            "description",
            "service_code",
            "workflow_id",
        ]
        .iter()
        .all(|k| args[*k].is_null())
    {
        return Err(INVALID);
    }
    let allowed = match level {
        "all" => None,
        "team" => Some(active_team_agent_ids(tx, agent).await.map_err(storage)?),
        "personal" => Some(vec![agent]),
        _ => return Err(DENIED),
    };
    let id = if op == Change::Create {
        None
    } else {
        Some(integer(&args["process_id"])?)
    };
    let mut current = Value::Null;
    if let Some(id) = id {
        let engines = crate::app::process::capabilities::engines::catalogue(tx, false).await.map_err(database)?;
        current=sqlx::query_scalar(statements::SNAPSHOT_SELECT_DEFINITIONS)
          .bind(id).bind(&allowed).bind(engines).fetch_optional(&mut **tx).await.map_err(database)?.ok_or(DENIED)?;
        if current["native"] == true && op != Change::Delete {
            return Err(DENIED);
        }
    }
    let target = if args["agent_id"].is_null() {
        &current["agent"]
    } else {
        &args["agent_id"]
    };
    let owner = if target.is_null() && global {
        None
    } else {
        let selected = integer(target)?;
        if allowed
            .as_ref()
            .is_some_and(|group| !group.contains(&selected))
        {
            return Err(DENIED);
        }
        let version = crate::app::agent::lock_authorization_version(tx, selected)
            .await
            .map_err(storage)?
            .ok_or(DENIED)?;
        Some((selected, version))
    };
    if level == "team" {
        for selected in [&current["agent"], target] {
            let id = integer(selected)?;
            if id != agent {
                crate::app::agent::directory::management::lock_shared_team(tx, agent, id).await?;
            }
        }
    }
    let code = args["service_code"]
        .as_str()
        .or(current["service"].as_str())
        .unwrap_or_else(|| crate::app::process::capabilities::external::service_code());
    if (code != "fake" && !crate::app::process::capabilities::external::supports(code))
        && !(op == Change::Delete && current["native"] == true && code == "galaris")
    {
        return Err(DENIED);
    }
    let (service, stamp) = crate::app::process::capabilities::engines::lock_stamp(tx, code)
        .await
        .map_err(storage)?
        .ok_or(DENIED)?;
    let workflow = args["workflow_id"]
        .as_str()
        .or(current["workflow"].as_str())
        .ok_or(INVALID)?;
    let conflict:Option<String>=sqlx::query_scalar(statements::SNAPSHOT_SELECT_DEFINITIONS_2)
        .bind(service).bind(workflow).bind(id).fetch_optional(&mut **tx).await.map_err(database)?;
    Ok(
        json!({"eligible":conflict.is_none()&&current["deleted"]!=true,"conflict":conflict,"current":current,"target":owner,"service":service,"stamp":stamp}),
    )
}

pub async fn apply(
    tx: &mut Tx<'_>,
    manager: i32,
    op: Change,
    args: &Value,
    before: &Value,
    work: Option<Uuid>,
    operation: Uuid,
    encryption: Option<&crate::core::crypto::Encryption>,
) -> Result<Value, CapabilityError> {
    if matches!(op, Change::Retry | Change::AdminRetry) {
        return retry::apply(tx, op, args, before, work, operation, encryption).await;
    }
    if op.launch() {
        return start::apply(tx, args, before, work).await;
    }
    if op==Change::Signal{return Box::pin(signal::apply(tx,args,before)).await;}
    if before["eligible"] != true {
        return Err(DENIED);
    }
    if op == Change::DeleteRun {
        return delete::apply(tx, manager, args, before).await;
    }
    if matches!(op, Change::Analyze | Change::AdminAnalyze | Change::Refresh) {
        return analysis::apply(tx, op, args, before).await;
    }
    if op == Change::Share {
        return sharing::apply(tx, manager, args, before).await;
    }
    if op.run() {
        return controls::apply(tx, op, args, before).await;
    }
    if op.owner() {
        return definitions::apply(tx, manager, op, args, before).await;
    }
    let service = integer(&before["service"])?;
    let owner = if before["target"].is_null() {
        None
    } else {
        Some(integer(&before["target"][0])?)
    };
    let label = args["label"].as_str();
    let workflow = args["workflow_id"].as_str();
    let description = args["description"].as_str();
    let id:i32=match op{
        Change::Signal|Change::Sync|Change::DeleteRun|Change::Retry|Change::AdminRetry|Change::Analyze|Change::AdminAnalyze|Change::Refresh|Change::Start|Change::AdminStart|Change::Control|Change::Cancel|Change::AdminCancel|Change::Share|Change::New|Change::Save|Change::Restore|Change::Archive=>return Err(DENIED),
        Change::Create=>sqlx::query_scalar(statements::APPLY_INSERT_SHARE_CONFIGS)
          .bind(Uuid::new_v4()).bind(owner).bind(service).bind(workflow).bind(label).bind(description).bind(manager).fetch_one(&mut **tx).await.map_err(database)?,
        Change::Edit=>sqlx::query_scalar(statements::APPLY_UPDATE_DEFINITIONS)
          .bind(integer(&args["process_id"])?).bind(owner).bind(service).bind(workflow).bind(label).bind(args["clear_description"]==true).bind(description).bind(manager)
          .fetch_one(&mut **tx).await.map_err(database)?,
        Change::Delete=>{
            let id=integer(&args["process_id"])?;
            sqlx::query(statements::APPLY_UPDATE_DEFINITIONS_2)
               .bind(id).bind(manager).execute(&mut **tx).await.map_err(database)?;
            return Ok(json!({"process_id":id,"deleted":true}))
        },
    };
    let engines = crate::app::process::capabilities::engines::catalogue(tx, false).await.map_err(storage)?;
    let row:Metadata=sqlx::query_as(statements::APPLY_SELECT_DEFINITIONS).bind(id).bind(engines).fetch_one(&mut **tx).await.map_err(storage)?;
    Ok(json!(row))
}
