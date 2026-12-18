//! Agent-facing Process projections never return executable XML, grants,
//! provider configuration or hidden input values.
pub(crate) mod change;
pub(crate) mod activity;
pub(crate) mod pending;
pub(crate) mod preparation;
pub(crate) mod reply;
use super::run_access::{NATIVE_ACL, PRINCIPALS, SHARE_CONFIG};
use crate::app::{
    agent::directory::active_team_agent_ids, harness::contracts::InferenceError,
    services::native_capabilities::ProcessRead as Op,
};
use chrono::{DateTime, Utc};
use serde::Serialize;
use serde_json::{Map, Value, json};
use sqlx::{Postgres, Transaction};
use std::sync::LazyLock;
type Tx<'a> = Transaction<'a, Postgres>;
const INVALID: InferenceError = InferenceError::InvalidRequest("Invalid Process arguments");
const DENIED: InferenceError = InferenceError::Forbidden;
fn storage(_: sqlx::Error) -> InferenceError {
    InferenceError::Storage
}
pub(crate) fn schema(op: Op) -> Value {
    static INPUTS: LazyLock<Value> = LazyLock::new(|| {
        serde_json::from_str(include_str!("mcp_inputs.json")).expect("Process schemas")
    });
    INPUTS[op.tool().name].clone()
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
fn integer(value: &Value) -> Result<i32, InferenceError> {
    value
        .as_i64()
        .and_then(|v| i32::try_from(v).ok())
        .filter(|v| *v > 0)
        .ok_or(INVALID)
}
pub(crate) async fn read(
    tx: &mut Tx<'_>,
    agent: i32,
    op: Op,
    args: &Map<String, Value>,
    approved_connection: Option<i32>,
) -> Result<Value, InferenceError> {
    read_at(tx, agent, op, args, approved_connection, Utc::now()).await
}

/// A running node's duration changes with the wall clock. Recheck the
/// original observation at its own clock against current grants and rows.
pub(crate) async fn verify_metrics(
    tx: &mut Tx<'_>,
    agent: i32,
    args: &Map<String, Value>,
    result: &Value,
    approved_connection: Option<i32>,
) -> Result<(), InferenceError> {
    let instant = result["calculated_at"]
        .as_str()
        .ok_or(DENIED)?
        .parse::<DateTime<Utc>>()
        .map_err(|_| DENIED)?;
    if read_at(tx, agent, Op::Metrics, args, approved_connection, instant).await? != *result {
        return Err(DENIED);
    }
    Ok(())
}
async fn read_at(
    tx: &mut Tx<'_>,
    agent: i32,
    op: Op,
    args: &Map<String, Value>,
    approved_connection: Option<i32>,
    instant: DateTime<Utc>,
) -> Result<Value, InferenceError> {
    let data = Value::Object(args.clone());
    if !jsonschema::validator_for(&schema(op))
        .map_err(|_| InferenceError::Storage)?
        .is_valid(&data)
    {
        return Err(INVALID);
    }
    let mut approval = crate::app::services::native_capabilities::ConversationApproval {
        available: approved_connection.is_some(), required: false,
    };
    let (_, connection, level) = op.offer(tx, agent, &mut approval).await?;
    if approval.required && approved_connection != Some(connection) { return Err(DENIED) }
    let ids = match level.as_str() {
        "all" => None,
        "team" => Some(active_team_agent_ids(tx, agent).await.map_err(storage)?),
        "personal" => Some(vec![agent]),
        _ => Some(vec![]),
    };
    let value=match op{
        Op::Engines=>Value::Array(sqlx::query_scalar("SELECT jsonb_build_object('id',id,'label',label,'code',code) FROM public.services WHERE code IN ('galaris','fake','n8n') ORDER BY label,id")
            .fetch_all(&mut **tx).await.map_err(storage)?),
        Op::List|Op::Get=>{
            let selected=if data["agent_id"].is_null(){None}else{Some(integer(&data["agent_id"])?)};
            if let Some(target)=selected && ids.as_ref().is_some_and(|group|!group.contains(&target)){return Err(DENIED)}
            let id=if op==Op::Get{Some(integer(&data["process_id"])?)}else{None};
            let limit=data["limit"].as_i64().unwrap_or(50);
            if !(1..=500).contains(&limit){return Err(INVALID)}
            let mut rows:Vec<Metadata>=sqlx::query_as("SELECT d.id,d.agent_id,d.service_id,coalesce(s.code,'') AS service_code,
              d.engine_process_id,d.label,d.description,d.created_at,d.updated_at FROM public.process_definitions d
              LEFT JOIN public.services s ON s.id=d.service_id AND s.code IN ('galaris','fake','n8n')
              WHERE d.deleted_at IS NULL AND ($1::integer[] IS NULL OR d.agent_id=ANY($1))
                AND ($2::integer IS NULL OR d.agent_id=$2) AND ($3::integer IS NULL OR d.id=$3)
              ORDER BY d.label,d.id LIMIT $4 FOR SHARE OF d")
              .bind(ids).bind(selected).bind(id).bind(limit).fetch_all(&mut **tx).await.map_err(storage)?;
            if id.is_some(){json!(rows.pop().ok_or(DENIED)?)}else{json!(rows)}
        },
        Op::RunList|Op::RunGet=>{
            let selected=if data["agent_id"].is_null(){None}else{Some(integer(&data["agent_id"])?)};
            let id=if op==Op::RunGet{Some(run_id(&data["run_id"])?)}else{None};
            super::run_router::catalogue::query(tx,agent,level=="personal",ids,selected,id,&data).await?
        },
        Op::Validate=>super::bpmn_linear_compiler::validation::validate(&data).ok_or(INVALID)?,
        Op::Metrics=>metrics(tx,agent,&data,if level=="personal"{Some(vec![])}else{ids},instant).await?,
        Op::Occurrence=>occurrence(tx,agent,&data,if level=="personal"{Some(vec![])}else{ids}).await?,
        Op::Children=>children(tx,agent,&data,if level=="personal"{Some(vec![])}else{ids}).await?,
        Op::History=>history(tx,agent,&data,ids).await?,
    };
    if value.to_string().len() > 1_000_000 {
        return Err(INVALID);
    }
    Ok(value)
}
async fn history(
    tx: &mut Tx<'_>,
    agent: i32,
    args: &Value,
    ids: Option<Vec<i32>>,
) -> Result<Value, InferenceError> {
    let page = args["page"].as_i64().unwrap_or(1);
    let limit = args["page_size"].as_i64().unwrap_or(50);
    if page < 1 || !matches!(limit, 10 | 20 | 50 | 100 | 500) {
        return Err(INVALID);
    }
    let offset = (page - 1).checked_mul(limit).ok_or(INVALID)?;
    let query=format!("{PRINCIPALS} SELECT d.id FROM public.process_definitions d {SHARE_CONFIG}
        WHERE d.deleted_at IS NULL AND d.code=$1 AND d.bpmn_xml IS NOT NULL AND ($6::integer[] IS NULL OR d.agent_id=ANY($6) OR {NATIVE_ACL}) FOR SHARE OF d");
    let id: i32 = sqlx::query_scalar(&query)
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
        "SELECT count(*) FROM public.process_definition_revisions WHERE process_id=$1",
    )
    .bind(id)
    .fetch_one(&mut **tx)
    .await
    .map_err(storage)?;
    let rows:Vec<(i32,DateTime<Utc>,Option<i32>)>=sqlx::query_as("SELECT revision,created_at,author_agent_id FROM public.process_definition_revisions WHERE process_id=$1 ORDER BY revision DESC LIMIT $2 OFFSET $3")
        .bind(id).bind(limit).bind(offset).fetch_all(&mut **tx).await.map_err(storage)?;
    let items=rows.into_iter().map(|(revision,time,author)|json!({"revision":revision,"created_at":time.to_rfc3339_opts(if time.timestamp_subsec_micros()==0{chrono::SecondsFormat::Secs}else{chrono::SecondsFormat::Micros},false),"author_agent_id":author})).collect::<Vec<_>>();
    Ok(
        json!({"items":items,"total":total,"offset":offset,"limit":limit,"has_more":offset.saturating_add(limit)<total}),
    )
}

fn run_id(value: &Value) -> Result<uuid::Uuid, InferenceError> {
    let id = value.as_str().ok_or(INVALID)?.trim();
    uuid::Uuid::parse_str(id.strip_prefix("galaris://processes/runs/").unwrap_or(id))
        .map_err(|_| INVALID)
}
async fn children(
    tx: &mut Tx<'_>,
    agent: i32,
    args: &Value,
    delegated: Option<Vec<i32>>,
) -> Result<Value, InferenceError> {
    let id = run_id(&args["run_id"])?;
    let page = args["page"].as_i64().unwrap_or(1);
    let limit = args["page_size"].as_i64().unwrap_or(50);
    if page < 1 || !matches!(limit, 10 | 20 | 50 | 100 | 500) {
        return Err(INVALID);
    }
    let offset = (page - 1).checked_mul(limit).ok_or(INVALID)?;
    // Authorize the parent and each child in a single snapshot, before
    // counting. An opaque child must not change pagination.
    let sql=format!("{PRINCIPALS}, visible AS (
       SELECT r.id,r.status,r.launch_snapshot->>'process_label' AS process_label,r.engine_code,r.parent_run_id,r.created_at
       FROM public.process_runs r LEFT JOIN public.process_definitions d ON d.id=r.process_id {SHARE_CONFIG}
       WHERE (r.id=$1 OR r.parent_run_id=$1) AND r.deleted_at IS NULL
       AND ($6::integer[] IS NULL OR r.launcher_agent_id=ANY($6) OR (d.deleted_at IS NULL AND {NATIVE_ACL}))
    ),children AS (SELECT * FROM visible WHERE parent_run_id=$1),
    selected AS (SELECT * FROM children ORDER BY created_at,id OFFSET $7 LIMIT $8)
    SELECT jsonb_build_object('items',coalesce((SELECT jsonb_agg(jsonb_build_object('id',id,'status',status,'process_label',coalesce(process_label,''),'engine_code',engine_code) ORDER BY created_at,id) FROM selected),'[]'::jsonb),
    'total',(SELECT count(*) FROM children),'page',$9::bigint,'page_size',$8::bigint)
    WHERE EXISTS(SELECT FROM visible WHERE id=$1 AND engine_code='galaris')");
    sqlx::query_scalar(&sql)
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
) -> Result<Value, InferenceError> {
    let id = run_id(&args["run_id"])?;
    let node = run_id(&args["occurrence_id"])?;
    // A receipt may attest an approval but must never convey its continuation.
    let sql=format!("{PRINCIPALS}, visible AS (
       SELECT r.id,r.engine_code FROM public.process_runs r LEFT JOIN public.process_definitions d ON d.id=r.process_id {SHARE_CONFIG}
       WHERE (r.id=$1 OR r.id IN (SELECT child_run_id FROM public.process_node_attempts WHERE node_run_id=$7))
          AND r.deleted_at IS NULL
          AND ($6::integer[] IS NULL OR r.launcher_agent_id=ANY($6) OR (d.deleted_at IS NULL AND {NATIVE_ACL}))
    )
    SELECT jsonb_build_object('id',n.id,'node_key',n.node_key,'status',n.status,'output',n.output,
      'body_path',coalesce(n.context->'body_path','[]'::jsonb),'iteration',coalesce(n.context#>'{{loop,index}}',n.context->'foreach_index'),
      'attempts',coalesce((SELECT jsonb_agg(jsonb_build_object('id',a.id,'number',a.number,'status',a.status,'input',a.input,'prompt',a.prompt,
      'receipt',CASE WHEN jsonb_typeof(a.receipt)='object' THEN
        (a.receipt - ARRAY['signature','calls','deadline','reply','rest_effect','rest_effect_retry_at']::text[]
         - CASE WHEN a.receipt ? 'signature' THEN 'arguments' ELSE 'signature' END) #- '{{authorization,continuation}}'
         ELSE NULL END,
      'work_uri','galaris://work/'||a.work_id::text,'child_run_id',child.id,'error',a.error)
      ORDER BY a.number) FROM public.process_node_attempts a LEFT JOIN visible child ON a.child_run_id=child.id WHERE a.node_run_id=n.id),'[]'::jsonb)),
      n.started_at,n.finished_at FROM public.process_node_runs n JOIN visible parent ON parent.id=n.run_id
      WHERE n.id=$7 AND n.run_id=$1 AND parent.engine_code='galaris'");
    let (mut value, started, finished): (Value, Option<DateTime<Utc>>, Option<DateTime<Utc>>) =
        sqlx::query_as(&sql)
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
) -> Result<Value, InferenceError> {
    let id = run_id(&args["run_id"])?;
    let query = include_str!("mcp/metrics.sql")
        .replace(
            "/* principals */",
            &PRINCIPALS.replacen("WITH principals", "WITH RECURSIVE principals", 1),
        )
        .replace("/* sharing */", SHARE_CONFIG)
        .replace("/* native ACL */", NATIVE_ACL);
    let mut result: Value = sqlx::query_scalar(&query)
        .bind(id)
        .bind(None::<i32>)
        .bind(false)
        .bind(agent)
        .bind(false)
        .bind(delegated)
        .bind(instant)
        .fetch_optional(&mut **tx)
        .await
        .map_err(storage)?
        .ok_or(DENIED)?;
    result["calculated_at"] = json!(instant.to_rfc3339_opts(chrono::SecondsFormat::Micros, false));
    Ok(result)
}

/// Prefer live runs over a new launch. The query never projects variables,
/// input dossiers, answers or process bodies.
pub(crate) const DISPATCH_RUNS: &str = "
    SELECT 'run','galaris://processes/runs/'||r.id,left(d.label,48),r.status,false
    FROM src JOIN process_runs r ON r.launcher_agent_id=$1 AND r.requester_user_id=$2
    JOIN process_definitions d ON d.id=r.process_id AND d.deleted_at IS NULL AND d.code IS NOT NULL
    JOIN share_configs c ON c.id=d.share_id AND c.deleted_at IS NULL AND c.resource_kind='process'
    WHERE r.deleted_at IS NULL AND r.engine_code='galaris' AND r.status IN ('waiting','running','queued')
      AND EXISTS (SELECT FROM share_effective_access e WHERE e.share_id=c.id AND e.agent_id=$1)
      AND (src.room IS NULL OR EXISTS (SELECT FROM conversation_process_links l
         JOIN conversation_rounds b ON b.id=l.round_id WHERE l.process_run_id=r.id AND b.room_id=src.room AND b.requester_user_id=$2))
    ORDER BY (r.status='waiting') DESC,r.created_at DESC,r.id LIMIT 4";

pub(crate) const DISPATCH_DEFINITIONS: &str = "
    SELECT 'workflow',d.engine_process_id,left(d.label,48),'',false
    FROM src JOIN process_definitions d ON d.agent_id=$1
    JOIN services s ON s.id=d.service_id AND s.code='galaris'
    WHERE d.deleted_at IS NULL AND NOT d.archived AND d.code IS NOT NULL
      AND length(d.engine_process_id) BETWEEN 1 AND 64
      AND NOT starts_with(d.engine_process_id,'agent_admin:')
      AND NOT starts_with(d.engine_process_id,'service_admin:')
      AND EXISTS (SELECT FROM share_effective_access e WHERE e.share_id=d.share_id AND e.agent_id=$1)
    ORDER BY d.id DESC LIMIT 8";
