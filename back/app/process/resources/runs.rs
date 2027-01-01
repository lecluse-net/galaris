//! Agent-facing run observations never refresh an engine or start a worker.
use crate::app::process::persistence::resources as statements;
use crate::app::process::capabilities::CapabilityError;
use serde_json::{Value, json};
use sqlx::{Postgres, Transaction};
use uuid::Uuid;

type Tx<'a> = Transaction<'a, Postgres>;
type Result<T> = std::result::Result<T, CapabilityError>;
const PAGE: i64 = 50;
const INVALID: CapabilityError = CapabilityError::InvalidRequest("Invalid Process run page.");

fn storage(_: sqlx::Error) -> CapabilityError {
    CapabilityError::Storage
}

#[derive(sqlx::FromRow)]
struct Entry {
    engine_code: String,
    summary: Value,
}

fn protect_text(row: &mut Value, fields: &[&str]) {
    for &field in fields {
        if let Some(text) = row[field].as_str() {
            row[field] = json!(super::safe(text));
        }
    }
}

fn run_scope() -> String {
    statements::run_scope_scope_runs()
}

pub async fn authorize_observation(
    tx: &mut Tx<'_>, agent: i32, ids: &[Uuid], native: bool,
) -> Result<()> {
    let delegated = super::delegation(tx, agent).await?;
    let scope = run_scope();
    let sql = statements::authorize_observation_select(&scope);
    let rows = sqlx::query_scalar::<_, Uuid>(sqlx::AssertSqlSafe(sql.as_str()))
        .bind(ids).bind(None::<i32>).bind(false).bind(agent)
        .bind(false).bind(delegated).bind(native)
        .fetch_all(&mut **tx).await.map_err(storage)?;
    (rows.len() == ids.len()).then_some(()).ok_or(CapabilityError::Forbidden)
}

async fn visible(
    tx: &mut Tx<'_>,
    agent: i32,
    id: Option<Uuid>,
    query: &str,
    offset: i64,
    limit: i64,
) -> Result<Vec<Entry>> {
    // Personal launch is sufficient only for external runs. A native run
    // inherits the current definition's sharing policy, even for its launcher.
    let delegated = super::delegation(tx, agent).await?;
    let scope = run_scope();
    let sql = statements::visible_select(&scope);
    let mut rows = sqlx::query_as::<_, Entry>(sqlx::AssertSqlSafe(sql.as_str()))
        .bind(id).bind(None::<i32>).bind(false).bind(agent)
        .bind(false).bind(delegated).bind(query)
        .bind(offset.max(0)).bind(limit.max(1))
        .fetch_all(&mut **tx).await.map_err(storage)?;
    for row in &mut rows {
        protect_text(&mut row.summary, &["label", "workflow_id", "status"]);
    }
    Ok(rows)
}

pub async fn matching(
    tx: &mut Tx<'_>,
    agent: i32,
    query: &str,
    offset: i64,
    limit: i64,
) -> Result<Vec<Value>> {
    Ok(visible(tx, agent, None, query, offset, limit)
        .await?
        .into_iter()
        .map(|row| row.summary)
        .collect())
}

async fn entry(tx: &mut Tx<'_>, agent: i32, id: Uuid) -> Result<Entry> {
    visible(tx, agent, Some(id), "", 0, 1)
        .await?
        .pop()
        .ok_or(CapabilityError::Forbidden)
}

/// Data, attachments and provenance are native resources only.
pub(super) async fn authorize(tx: &mut Tx<'_>, agent: i32, id: Uuid) -> Result<()> {
    authorize_observation(tx, agent, &[id], true).await
}

pub async fn data(tx: &mut Tx<'_>, agent: i32, id: Uuid) -> Result<(Value, i32)> {
    authorize(tx, agent, id).await?;
    sqlx::query_as(statements::DATA_SELECT_RUNS)
        .bind(id)
        .fetch_one(&mut **tx)
        .await
        .map_err(storage)
}

pub async fn fetch(
    tx: &mut Tx<'_>,
    agent: i32,
    id: Uuid,
    page: i64,
    after_event: i64,
) -> Result<Value> {
    if page < 1 || after_event < 0 {
        return Err(INVALID);
    }
    let end = page.checked_mul(PAGE).ok_or(INVALID)?;
    let offset = end - PAGE;
    let row = entry(tx, agent, id).await?;
    let native = row.engine_code == "galaris";
    if !native && (page != 1 || after_event != 0) {
        return Err(INVALID);
    }
    // Select public facts explicitly. Raw snapshots, callback material,
    // arbitrary outputs, occurrence contexts and event payloads stay private.
    let mut detail: Value = sqlx::query_scalar(
        statements::FETCH_SELECT_FINISHED_AT,
    )
    .bind(id)
    .fetch_one(&mut **tx)
    .await
    .map_err(storage)?;
    protect_text(&mut detail, &["engine_code","service_code","error_code"]);
    let mut view = row.summary;
    view.as_object_mut().ok_or(CapabilityError::Storage)?
        .append(detail.as_object_mut().ok_or(CapabilityError::Storage)?);
    if !native {
        return Ok(view);
    }
    let total: i64 = sqlx::query_scalar(statements::FETCH_SELECT_NODE_RUNS)
        .bind(id)
        .fetch_one(&mut **tx)
        .await
        .map_err(storage)?;
    let mut nodes: Vec<Value> = sqlx::query_scalar(
        statements::FETCH_SELECT_NODE_RUNS_2,
    )
    .bind(id).bind(offset).bind(PAGE)
    .fetch_all(&mut **tx).await.map_err(storage)?;
    let mut events: Vec<Value> = sqlx::query_scalar(
        statements::FETCH_SELECT_RUN_EVENTS,
    )
    .bind(id).bind(after_event).bind(PAGE)
    .fetch_all(&mut **tx).await.map_err(storage)?;
    for node in &mut nodes {
        protect_text(node, &["node_key","status"]);
    }
    for event in &mut events {
        protect_text(event, &["type"]);
    }
    let cursor = events.last().and_then(|event| event["id"].as_i64()).unwrap_or(after_event);
    view["page"] = json!(page);
    view["total"] = json!(total);
    view["page_size"] = json!(PAGE);
    view["next_node_page"] = json!((total > end).then_some(page + 1));
    view["event_cursor"] = json!(cursor);
    view["next_event_cursor"] = json!((events.len() == PAGE as usize).then_some(cursor));
    view["nodes"] = Value::Array(nodes);
    view["events"] = Value::Array(events);
    Ok(view)
}

#[cfg(all(test, galaris_server))]
pub(super) async fn fixture(
    tx: &mut Tx<'_>,
) -> std::result::Result<(i32, i32, Uuid, Uuid), sqlx::Error> {
    let tag = Uuid::new_v4().simple().to_string();
    let (owner, viewer): (i32, i32) = sqlx::query_as(
        "WITH manager AS (
             INSERT INTO public.users(email,hashed_password,is_active)
             VALUES($1,'unused',true) RETURNING id
         ), t AS (
             INSERT INTO public.titles(label,gender) VALUES('Synthetic','N') RETURNING id
         ), a AS (
             INSERT INTO public.agents(user_id,title_id,code,first_name,last_name)
             SELECT manager.id,t.id,$2::text||n,'Synthetic','Process' FROM manager,t,generate_series(1,2) n
             RETURNING id
         ) SELECT min(id),max(id) FROM a",
    )
    .bind(format!("run-{tag}@example.invalid"))
    .bind(&tag)
    .fetch_one(&mut **tx)
    .await?;
    let run = Uuid::new_v4();
    let share = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO public.services(code,label,description,connection_schema)
         VALUES('galaris','Galaris','','{}') ON CONFLICT(code) DO NOTHING",
    )
    .execute(&mut **tx)
    .await?;
    sqlx::query(
        "WITH sharing AS (
            INSERT INTO public.share_configs(id,resource_kind) VALUES($1,'process') RETURNING id
         ), permission AS (
            INSERT INTO public.share_grants(id,share_id,agent_id)
            SELECT gen_random_uuid(),id,$2 FROM sharing
         ), definition AS (
            INSERT INTO public.process_definitions(agent_id,service_id,engine_process_id,label,code,share_id,share_kind)
            SELECT $3,s.id,$4,'Synthetic run %_',$4,sharing.id,'process'
            FROM public.services s,sharing WHERE s.code='galaris' RETURNING id
         )
         INSERT INTO public.process_runs(id,process_id,launcher_agent_id,engine_code,correlation_id,
             callback_token,status,launch_snapshot,engine_metadata,raw_snapshot)
         SELECT $5,id,$3,'galaris',$4,'private-synthetic','running',
             jsonb_build_object('private','private-synthetic'),
             jsonb_build_object('private','private-synthetic'),
             jsonb_build_object('private','private-synthetic') FROM definition",
    )
    .bind(share)
    .bind(viewer)
    .bind(owner)
    .bind(format!("run-{tag}"))
    .bind(run)
    .execute(&mut **tx)
    .await?;
    Ok((owner, viewer, run, share))
}

#[cfg(all(test, galaris_server))]
include!("../tests/resources/runs/cases.rs");
