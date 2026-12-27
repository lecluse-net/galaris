//! Durable native Process admission in the caller's transaction.

use chrono::Utc;
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use sqlx::{FromRow, PgConnection};
use uuid::Uuid;

use super::{execution_plan::Plan, scheduled_definition};
use crate::app::{
    connection::capabilities,
    services::native_capabilities::PROCESS_START,
};

mod goal;
pub(crate) use goal::admit_goal;
#[cfg(test)]
pub(crate) use super::external_dispatch::check_scheduled_delivery;

pub(super) const PROFILE: &str = "deterministic-bpmn/v1";

#[derive(Debug)]
pub(crate) enum Error {
    Unavailable,
    Unsupported,
    Storage(sqlx::Error),
}

impl From<sqlx::Error> for Error {
    fn from(error: sqlx::Error) -> Self {
        Self::Storage(error)
    }
}

/// Resolve the same live principals and activities as an interactive
/// launch. A local calculation without an actor needs no extra delegation.
pub(super) async fn scheduled_plan(
    db: &mut PgConnection,
    agent: i32,
    requester: Option<i32>,
    graph: &Value,
    origin: &mut Value,
) -> Result<Plan, Error> {
    if let Some(plan) = Plan::from_frozen(graph).filter(Plan::is_local) {
        return Ok(plan);
    }
    let user = match requester {
        Some(id) => id,
        None => crate::app::agent::lock_active_manager(db, agent)
            .await?
            .ok_or(Error::Unavailable)?,
    };
    let plan = Plan::for_requester(graph, agent, user).ok_or(Error::Unsupported)?;
    let mut tx = sqlx::Connection::begin(&mut *db).await?;
    if !super::run_access::Grants::lock_execution(&mut tx, user, None)
        .await?
        .any(&["PROCESS_LAUNCH", "PROCESS_ADMIN"])
    {
        return Err(Error::Unavailable);
    }
    super::native_launch::check_requester(&mut tx, user, None, agent, &plan)
        .await
        .map_err(|_| Error::Unavailable)?;
    tx.commit().await?;
    origin["native_scheduled_requester"] = json!(user);
    origin["native_work_requester"] = json!(user);
    Ok(plan)
}

pub(crate) async fn admit_calendar(
    db: &mut PgConnection,
    agent: i32,
    definition: i32,
    trigger: Uuid,
    scheduled_by_agent: bool,
) -> Result<Uuid, Error> {
    let key = format!("calendar-trigger:{trigger}");
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1, 0))")
        .bind(format!("galaris-process-admit:{agent}:{definition}"))
        .execute(&mut *db)
        .await?;
    let definition_row = visible_definition(db, agent, definition, scheduled_by_agent)
        .await?
        .ok_or(Error::Unavailable)?;
    let existing: Option<Uuid> = sqlx::query_scalar(
        "SELECT id FROM public.process_runs
         WHERE launcher_agent_id=$1 AND process_id=$2 AND idempotency_key=$3 AND deleted_at IS NULL",
    )
    .bind(agent)
    .bind(definition)
    .bind(&key)
    .fetch_optional(&mut *db)
    .await?;
    if let Some(run) = existing {
        return Ok(run);
    }

    if definition_row.engine == "n8n" {
        return goal::external(db,agent,definition,definition_row,&key,None,
            json!({"calendar_trigger":true,"calendar_trigger_id":trigger,"calendar_dispatch_runtime":"rust",
                "scheduled_by_agent":scheduled_by_agent})).await;
    }
    if definition_row.engine != "galaris" {
        return Err(Error::Unsupported);
    }
    let xml = definition_row.xml.as_deref().ok_or(Error::Unsupported)?;
    let graph = super::signal_starts::projection::select(xml, None, &Value::Null)?
        .graph()
        .ok_or(Error::Unsupported)?;
    let mut origin = json!({"scheduled_definition_id":definition,"calendar_trigger":true,
        "scheduled_by_agent":scheduled_by_agent,"calendar_dispatch_runtime":"rust"});
    let plan = scheduled_plan(db, agent, None, &graph, &mut origin).await?;
    let input = plan.input(&Map::new()).map_err(|_| Error::Unavailable)?;
    enqueue(
        db,
        agent,
        definition,
        definition_row,
        plan,
        graph,
        input,
        Some(&key),
        origin,
        None,
        None,
    )
    .await
}

pub(super) struct Human<'a> {
    pub(super) user: i32,
    pub(super) provided: &'a Map<String, Value>,
    pub(super) fingerprint: &'a str,
}

pub(super) async fn enqueue(
    db: &mut PgConnection,
    agent: i32,
    definition: i32,
    definition_row: Definition,
    plan: Plan,
    graph: Value,
    input: Map<String, Value>,
    key: Option<&str>,
    origin: Value,
    work: Option<Uuid>,
    human: Option<Human<'_>>,
) -> Result<Uuid, Error> {
    let mut origin = origin;
    origin["participant_agents"] = json!(plan.participants(agent));
    let selected = plan.selected_inputs().map(|name| {
        (name, input.get(name).is_some_and(|v| plan.uses_default(name, v)))
    }).collect();
    record(db, agent, definition, definition_row, &plan.start, selected, graph, input, key, origin, work, human).await
}

/// Shared launch snapshot, immutable provenance and initial events. A caller
/// that advances the start job inline must do so in the same transaction.
pub(super) async fn record(
    db: &mut PgConnection,
    agent: i32,
    definition: i32,
    definition_row: Definition,
    start: &str,
    selected: Vec<(&String, bool)>,
    graph: Value,
    input: Map<String, Value>,
    key: Option<&str>,
    origin: Value,
    work: Option<Uuid>,
    human: Option<Human<'_>>,
) -> Result<Uuid, Error> {
    let xml = definition_row.xml.ok_or(Error::Unsupported)?;
    let run = Uuid::new_v4();
    let mut origin = origin;
    let mut input = input;
    super::launch_files::bind(run, &mut origin, &mut input);
    let recorded = Utc::now();
    let mut origins = Map::new();
    for (name, uses_default) in selected {
        if let Some(value) = input.get(name) {
            let bytes = serde_json::to_vec(value).map_err(|_| Error::Unavailable)?;
            let mut provenance = json!({"kind":"agent","value_sha256":format!("{:x}",Sha256::digest(bytes)),"recorded_at":recorded});
            if let Some(person) = human.as_ref().filter(|h| h.provided.contains_key(name)) {
                provenance["kind"] = json!("human");
                provenance["actor_user_id"] = json!(person.user);
            } else if uses_default {
                provenance["kind"] = json!("default");
                provenance["definition_revision"] = json!(definition_row.revision);
            }
            origins.insert(name.to_owned(), provenance);
        }
    }

    let mut snapshot = json!({
        "version":1,"workflow_id":definition_row.workflow,"process_label":definition_row.label,
        "service_code":"galaris","input":input,"files":[],"participant_agents":[agent],"start_event_id":start,
        "definition":{"xml":xml,"graph":graph,"revision":definition_row.revision},
    });
    snapshot
        .as_object_mut()
        .ok_or(Error::Unavailable)?
        .extend(origin.as_object().cloned().ok_or(Error::Unavailable)?);
    if human.is_some()
        || snapshot["event_dispatch_runtime"] == "rust"
        || snapshot["mcp_dispatch_runtime"] == "rust"
        || snapshot["calendar_dispatch_runtime"] == "rust"
    {
        let bundle = sqlx::query_scalar::<_, Option<Value>>(
            "SELECT bpmn_sources FROM public.process_definition_revisions
             WHERE process_id=$1 AND revision=$2",
        )
        .bind(definition)
        .bind(definition_row.revision)
        .fetch_optional(&mut *db)
        .await?
        .flatten();
        if let Some(Value::Object(mut bundle)) = bundle {
            for key in ["imports", "location"] {
                if let Some(value) = bundle.remove(key) {
                    snapshot["definition"][key] = value;
                }
            }
        }
    }
    sqlx::query(
        "INSERT INTO public.process_runs (id,process_id,launcher_agent_id,engine_code,correlation_id,
               callback_token,launch_snapshot,input,idempotency_key,engine_metadata,input_provenance,work_id,
               requester_user_id,content_fingerprint)
         VALUES ($1,$2,$3,'galaris',$4,$5,$6,$7,$8,$9,$10,$11,$12,$13)",
    )
    .bind(run)
    .bind(definition)
    .bind(agent)
    .bind(format!("proc-{}", run.simple()))
    .bind(format!("{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple()))
    .bind(&snapshot)
    .bind(Value::Object(input))
    .bind(key)
    .bind(json!({"native":{"execution_profile":PROFILE,"initialized":false,"status":"queued"}}))
    .bind(Value::Object(origins.clone()))
    .bind(work)
    .bind(human.as_ref().map(|h| h.user).or_else(||
        snapshot["native_scheduled_requester"].as_i64().and_then(|n| i32::try_from(n).ok())))
    .bind(human.as_ref().map(|h| h.fingerprint))
    .execute(&mut *db)
    .await?;
    queue_start(
        db,
        run,
        true,
        json!({"workflow_id":definition_row.workflow}),
        json!({"service_code":"galaris"}),
        (!origins.is_empty()).then(|| json!({"changes":origins})),
    )
    .await?;
    Ok(run)
}

#[derive(FromRow)]
pub(super) struct Definition {
    pub(super) engine: String,
    pub(super) workflow: String,
    pub(super) label: String,
    pub(super) xml: Option<String>,
    pub(super) revision: i32,
}

// No one-action approval is active in a scheduled job. The built-in
// process_start declaration defaults to Ask, so only an Enabled policy permits it.
async fn automatic_start(db: &mut PgConnection, agent: i32) -> Result<bool, sqlx::Error> {
    match capabilities::lock_agent_enabled(db, agent, "process", PROCESS_START.capability()).await {
        Ok(enabled) => Ok(enabled),
        Err(capabilities::Error::Storage(error)) => Err(error),
        Err(_) => Ok(false),
    }
}

/// Bind a public process code to the agent and revision before scheduling.
/// A one-shot approval cannot authorize automatic future launches.
pub(crate) async fn scheduled_target(
    db: &mut PgConnection,
    agent: i32,
    code: &str,
) -> Result<Option<(i32, i32, String)>, sqlx::Error> {
    let rows: Vec<i32> = sqlx::query_scalar(
        "SELECT id FROM public.process_definitions
         WHERE code=$1 AND deleted_at IS NULL AND NOT archived ORDER BY id LIMIT 2 FOR SHARE",
    )
    .bind(code)
    .fetch_all(&mut *db)
    .await?;
    let [id] = rows.as_slice() else {
        return Ok(None);
    };
    Ok(visible_definition(db, agent, *id, true)
        .await?
        .map(|definition| (*id, definition.revision, definition.label)))
}

pub(super) async fn visible_definition(
    db: &mut PgConnection,
    agent: i32,
    definition: i32,
    scheduled_by_agent: bool,
) -> Result<Option<Definition>, sqlx::Error> {
    if scheduled_by_agent && !automatic_start(db, agent).await? {
        return Ok(None);
    }
    let row = sqlx::query_as(
        "SELECT d.engine_process_id AS workflow,d.label,d.bpmn_xml AS xml,d.revision,s.code AS engine
         FROM public.process_definitions d JOIN public.services s ON s.id=d.service_id
         WHERE d.id=$1 AND d.deleted_at IS NULL AND NOT d.archived
           AND EXISTS (SELECT FROM public.agents a WHERE a.id=$2 AND a.deleted_at IS NULL)
         FOR SHARE OF d",
    ).bind(definition).bind(agent).fetch_optional(&mut *db).await?;
    if row.is_some()
        && scheduled_definition::options(db, agent, Some(definition))
            .await?
            .is_empty()
    {
        return Ok(None);
    }
    Ok(row)
}

/// Queue a newly admitted run and publish the ordered journal before issuing
/// its commit-scoped wakeup. External callbacks own their event ID namespace.
pub(super) async fn queue_start(
    db: &mut PgConnection,
    run: Uuid,
    native: bool,
    created: Value,
    requested: Value,
    provenance: Option<Value>,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "WITH job AS (
             INSERT INTO public.process_start_jobs(run_id) VALUES($1) RETURNING run_id
         )
         INSERT INTO public.process_run_events(run_id,event_id,source,event_type,payload)
         SELECT job.run_id,e.key,e.source,e.kind,e.payload FROM job CROSS JOIN (VALUES
             (1,CASE WHEN $2 THEN 'run:created' END,'galaris','run.created',$3::jsonb),
             (2,CASE WHEN $2 THEN 'engine:start:requested' END,'galaris','engine.start.requested',$4::jsonb),
             (3,'run:inputs:origins','native','run.inputs.provenance',$5::jsonb)
         ) e(ordinal,key,source,kind,payload) WHERE e.payload IS NOT NULL ORDER BY e.ordinal",
    )
    .bind(run)
    .bind(native)
    .bind(created)
    .bind(requested)
    .bind(provenance)
    .execute(&mut *db)
    .await?;
    super::realtime::created(db, run).await
}

pub(super) async fn event(
    db: &mut PgConnection,
    run: Uuid,
    id: &str,
    source: &str,
    kind: &str,
    payload: Value,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO public.process_run_events (run_id,event_id,source,event_type,payload)
         VALUES ($1,$2,$3,$4,$5) ON CONFLICT (run_id,event_id) DO NOTHING",
    )
    .bind(run)
    .bind(id)
    .bind(source)
    .bind(kind)
    .bind(payload)
    .execute(db)
    .await?;
    Ok(())
}
