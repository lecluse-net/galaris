//! Agent-facing Process projections never return executable XML, grants,
//! provider configuration or hidden input values.
use crate::app::process::persistence::mcp as statements;
pub mod change;
pub mod activity;
pub mod pending;
mod observations;
pub use observations::authorize_observation;
pub mod preparation;
pub mod reply;
use crate::app::{
    agent::directory::active_team_agent_ids, process::capabilities::CapabilityError,
};
use chrono::{DateTime, Utc};
use serde::Serialize;
use serde_json::{Map, Value, json};
use sqlx::{Postgres, Transaction};
type Tx<'a> = Transaction<'a, Postgres>;
const INVALID: CapabilityError = CapabilityError::InvalidRequest("Invalid Process arguments");
const DENIED: CapabilityError = CapabilityError::Forbidden;
fn storage(_: sqlx::Error) -> CapabilityError {
    CapabilityError::Storage
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Op {
    Engines,
    List,
    Get,
    History,
    RunList,
    RunGet,
    Children,
    Occurrence,
    Metrics,
    Validate,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Change {
    Start,
    AdminStart,
    Control,
    Cancel,
    AdminCancel,
    Signal,
    Sync,
    DeleteRun,
    Retry,
    AdminRetry,
    Analyze,
    AdminAnalyze,
    Refresh,
    New,
    Save,
    Restore,
    Archive,
    Share,
    Create,
    Edit,
    Delete,
}
impl Change {
    pub fn launch(self) -> bool {
        matches!(self, Self::Start | Self::AdminStart)
    }
    pub fn run(self) -> bool {
        matches!(self, Self::Control | Self::Cancel | Self::AdminCancel)
    }
    pub fn owner(self) -> bool {
        matches!(
            self,
            Self::Start
                | Self::Analyze
                | Self::Retry
                | Self::Control
                | Self::Cancel
                | Self::Signal
                | Self::New
                | Self::Save
                | Self::Restore
                | Self::Archive
                | Self::Share
        )
    }
}
#[derive(sqlx::FromRow, Serialize)]
struct Metadata {
    id: i32,
    agent_id: Option<i32>,
    service_id: i32,
    service_code: String,
    engine_process_id: String,
    label: String,
    description: Option<String>,
    #[serde(serialize_with = "crate::core::http::timestamp")]
    created_at: DateTime<Utc>,
    #[serde(serialize_with = "crate::core::http::optional_timestamp")]
    updated_at: Option<DateTime<Utc>>,
}
fn integer(value: &Value) -> Result<i32, CapabilityError> {
    value
        .as_i64()
        .and_then(|v| i32::try_from(v).ok())
        .filter(|v| *v > 0)
        .ok_or(INVALID)
}
pub async fn read_observed(
    tx: &mut Tx<'_>, agent: i32, op: Op, data: Value, personal: bool, ids: Option<Vec<i32>>,
) -> Result<(Value, Option<Vec<uuid::Uuid>>), CapabilityError> {
    let mut observed = None;
    let value=match op{
        Op::Engines => json!(crate::app::process::capabilities::engines::references_in(
            &mut **tx, &super::engine_services::engines(),
        ).await.map_err(storage)?),
        Op::List|Op::Get=>{
            let selected=if data["agent_id"].is_null(){None}else{Some(integer(&data["agent_id"])?)};
            if let Some(target)=selected && ids.as_ref().is_some_and(|group|!group.contains(&target)){return Err(DENIED)}
            let id=if op==Op::Get{Some(integer(&data["process_id"])?)}else{None};
            let limit=data["limit"].as_i64().unwrap_or(50);
            if limit < 1{return Err(INVALID)}
            let engines = super::capabilities::engines::catalogue(tx, false).await.map_err(storage)?;
            let mut rows:Vec<Metadata>=sqlx::query_as(statements::READ_OBSERVED_SELECT_DEFINITIONS)
              .bind(ids).bind(selected).bind(id).bind(limit).bind(engines).bind(crate::app::process::capabilities::external::service_code())
        .fetch_all(&mut **tx).await.map_err(storage)?;
            if id.is_some(){json!(rows.pop().ok_or(DENIED)?)}else{json!(rows)}
        },
        Op::RunList|Op::RunGet=>{
            let selected=if data["agent_id"].is_null(){None}else{Some(integer(&data["agent_id"])?)};
            let id=if op==Op::RunGet{Some(run_id(&data["run_id"])?)}else{None};
            super::run_router::catalogue::query(tx,agent,personal,ids,selected,id,Some(&data)).await?
        },
        Op::Validate=>super::bpmn_linear_compiler::validation::validate(&data).ok_or(INVALID)?,
        Op::Metrics=>{
            let (page, runs) = metrics(tx,agent,&data,if personal{Some(vec![])}else{ids},Utc::now()).await?;
            observed = Some(runs);
            page
        },
        Op::Occurrence=>occurrence(tx,agent,&data,if personal{Some(vec![])}else{ids}).await?,
        Op::Children=>children(tx,agent,&data,if personal{Some(vec![])}else{ids}).await?,
        Op::History=>history(tx,agent,&data,ids).await?,
    };
    Ok((value, observed))
}
async fn history(
    tx: &mut Tx<'_>,
    agent: i32,
    args: &Value,
    ids: Option<Vec<i32>>,
) -> Result<Value, CapabilityError> {
    let page = args["page"].as_i64().unwrap_or(1);
    let limit = args["page_size"].as_i64().unwrap_or(50);
    if page < 1 || limit < 1 {
        return Err(INVALID);
    }
    let offset = (page - 1).checked_mul(limit).ok_or(INVALID)?;
    let query=statements::history_select_definitions();
    let id: i32 = sqlx::query_scalar(sqlx::AssertSqlSafe(query.as_str()))
        .bind(args["process_code"].as_str().ok_or(INVALID)?)
        .bind(None::<i32>)
        .bind(false)
        .bind(agent)
        .bind(false)
        .bind(ids)
        .fetch_optional(&mut **tx)
        .await
        .map_err(storage)?
        .ok_or(DENIED)?;
    let total: i64 = sqlx::query_scalar(
        statements::HISTORY_SELECT_DEFINITION_REVISIONS,
    )
    .bind(id)
    .fetch_one(&mut **tx)
    .await
    .map_err(storage)?;
    let rows:Vec<(i32,DateTime<Utc>,Option<i32>)>=sqlx::query_as(statements::HISTORY_SELECT_DEFINITION_REVISIONS_2)
        .bind(id).bind(limit).bind(offset).fetch_all(&mut **tx).await.map_err(storage)?;
    let items=rows.into_iter().map(|(revision,time,author)|json!({"revision":revision,"created_at":time.to_rfc3339_opts(if time.timestamp_subsec_micros()==0{chrono::SecondsFormat::Secs}else{chrono::SecondsFormat::Micros},false),"author_agent_id":author})).collect::<Vec<_>>();
    Ok(
        json!({"items":items,"total":total,"offset":offset,"limit":limit,"has_more":offset.saturating_add(limit)<total}),
    )
}

fn run_id(value: &Value) -> Result<uuid::Uuid, CapabilityError> {
    let id = value.as_str().ok_or(INVALID)?.trim();
    uuid::Uuid::parse_str(id.strip_prefix("galaris://processes/runs/").unwrap_or(id))
        .map_err(|_| INVALID)
}
async fn children(
    tx: &mut Tx<'_>,
    agent: i32,
    args: &Value,
    delegated: Option<Vec<i32>>,
) -> Result<Value, CapabilityError> {
    let id = run_id(&args["run_id"])?;
    let page = args["page"].as_i64().unwrap_or(1);
    let limit = args["page_size"].as_i64().unwrap_or(50);
    if page < 1 || limit < 1 {
        return Err(INVALID);
    }
    let offset = (page - 1).checked_mul(limit).ok_or(INVALID)?;
    // Authorize the parent and each child in a single snapshot, before
    // counting. An opaque child must not change pagination.
    let sql=statements::children_select_runs();
    sqlx::query_scalar(sqlx::AssertSqlSafe(sql.as_str()))
        .bind(id)
        .bind(None::<i32>)
        .bind(false)
        .bind(agent)
        .bind(false)
        .bind(delegated)
        .bind(offset)
        .bind(limit)
        .bind(page)
        .fetch_optional(&mut **tx)
        .await
        .map_err(storage)?
        .ok_or(DENIED)
}

async fn occurrence(
    tx: &mut Tx<'_>,
    agent: i32,
    args: &Value,
    delegated: Option<Vec<i32>>,
) -> Result<Value, CapabilityError> {
    let id = run_id(&args["run_id"])?;
    let node = run_id(&args["occurrence_id"])?;
    // A receipt may attest an approval but must never convey its continuation.
    let sql=statements::occurrence_select_runs();
    let (mut value, started, finished): (Value, Option<DateTime<Utc>>, Option<DateTime<Utc>>) =
        sqlx::query_as(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(id)
            .bind(None::<i32>)
            .bind(false)
            .bind(agent)
            .bind(false)
            .bind(delegated)
            .bind(node)
            .fetch_optional(&mut **tx)
            .await
            .map_err(storage)?
            .ok_or(DENIED)?;
    super::decisions::restore_occurrence(tx, id, node, &mut value)
        .await
        .map_err(storage)?;
    for (field, date) in [("started_at", started), ("finished_at", finished)] {
        value[field] = json!(date.map(|time| time.to_rfc3339_opts(
            if time.timestamp_subsec_micros() == 0 {
                chrono::SecondsFormat::Secs
            } else {
                chrono::SecondsFormat::Micros
            },
            false
        )));
    }
    Ok(value)
}

async fn metrics(
    tx: &mut Tx<'_>,
    agent: i32,
    args: &Value,
    delegated: Option<Vec<i32>>,
    instant: DateTime<Utc>,
) -> Result<(Value, Vec<uuid::Uuid>), CapabilityError> {
    let id = run_id(&args["run_id"])?;
    use super::persistence::metrics as accounting;
    let usage = accounting::consumption(tx, id, None, false, Some(agent), false,
        delegated.as_deref(), true).await.map_err(storage)?;
    let query = accounting::projection(true);
    let (mut result, runs): (Value, Vec<uuid::Uuid>) = sqlx::query_as(sqlx::AssertSqlSafe(query.as_str()))
        .bind(id)
        .bind(None::<i32>)
        .bind(false)
        .bind(agent)
        .bind(false)
        .bind(delegated)
        .bind(instant).bind(usage)
        .fetch_optional(&mut **tx)
        .await
        .map_err(storage)?
        .ok_or(DENIED)?;
    result["calculated_at"] = json!(instant.to_rfc3339_opts(chrono::SecondsFormat::Micros, false));
    Ok((result, runs))
}

pub use super::persistence::dispatch::dispatch_hints;
