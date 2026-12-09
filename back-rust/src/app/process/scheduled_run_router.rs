//! Browser inspection for the native runs owned by the Rust Calendar schedule.

use axum::{
    Json, Router,
    extract::{Path, Query, RawQuery, State},
    http::{HeaderMap, StatusCode},
    routing::get,
};
use serde::Deserialize;
use serde_json::{Map, Value, json};
use sqlx::{FromRow, PgConnection, Postgres, Transaction};
use uuid::Uuid;

use super::{
    run_access::{NATIVE_ACL, NATIVE_WRITE_ACL, PRINCIPALS, SHARE_CONFIG},
    scheduled_admission::PROFILE,
    scheduled_control::{CAN_CANCEL, CONTROL},
};
use crate::core::{
    authorize,
    http::{ApiError, AppState},
    user::Actor,
};

const READ: &[&str] = &["PROCESS_READ", "PROCESS_EDIT", "PROCESS_ADMIN"];

pub(super) fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/processes/internal/runs/{id}", get(inspect))
        .route("/api/processes/internal/runs/{id}/nodes/{node}", get(node))
        .route(
            "/api/processes/internal/runs/{id}/activities/{node}",
            get(activity),
        )
        .route("/api/processes/internal/runs/{id}/metrics", get(metrics))
        .route("/api/processes/internal/runs/{id}/children", get(children))
}

#[derive(Deserialize)]
struct Filters {
    #[serde(default = "first")]
    page: i64,
    #[serde(default = "page_size")]
    page_size: i64,
    #[serde(default)]
    after_event: i32,
    agent_id: Option<i32>,
}

fn first() -> i64 {
    1
}
fn page_size() -> i64 {
    50
}

fn offset(query: &Filters) -> Result<i64, ApiError> {
    if query.page < 1 || !(1..=500).contains(&query.page_size) || query.after_event < 0 {
        return Err(ApiError::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            "Invalid Process run pagination",
        ));
    }
    Ok((query.page - 1).saturating_mul(query.page_size))
}

#[derive(Deserialize)]
struct Agent {
    agent_id: Option<i32>,
}

#[derive(FromRow)]
struct RunView {
    status: String,
    view: Value,
    last_activity: chrono::DateTime<chrono::Utc>,
    writable: bool,
    stopping: bool,
    cancellable: bool,
}

async fn context<'pool>(
    state: &'pool AppState,
    actor: &Actor,
    headers: &HeaderMap,
    id: Uuid,
    as_agent: Option<i32>,
) -> Result<(Transaction<'pool, Postgres>, RunView), ApiError> {
    authorize::require_any(&state.pool, actor, headers, READ).await?;
    let mut tx = state.pool.begin().await?;
    sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ, READ ONLY")
        .execute(&mut *tx)
        .await?;
    if !authorize::check_any_in(&mut *tx, actor, READ).await? {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "Missing Process read privilege",
        ));
    }
    let global = authorize::check_any_in(&mut *tx, actor, &["AGENT_MANAGE_ALL"]).await?;
    let admin = authorize::check_any_in(&mut *tx, actor, &["PROCESS_ADMIN"]).await?;
    if let Some(agent) = as_agent {
        if agent <= 0 {
            return Err(ApiError::new(
                StatusCode::UNPROCESSABLE_ENTITY,
                "Invalid Agent",
            ));
        }
        let managed: bool = sqlx::query_scalar(
            "SELECT EXISTS (
            SELECT FROM public.agents WHERE id=$1 AND deleted_at IS NULL AND (user_id=$2 OR $3))",
        )
        .bind(agent)
        .bind(actor.user.id)
        .bind(global)
        .fetch_one(&mut *tx)
        .await?;
        if !managed {
            return Err(ApiError::new(
                StatusCode::FORBIDDEN,
                "Agent outside the current management scope",
            ));
        }
    }

    let row = sqlx::query_as(&format!(
        "{PRINCIPALS}
         SELECT r.status,greatest(r.created_at,r.updated_at,r.finished_at) AS last_activity,
           COALESCE({NATIVE_WRITE_ACL},false) AS writable,
           (r.engine_metadata#>'{{native,cancel_requested}}') IS NOT DISTINCT FROM 'true'::jsonb AS stopping,
           ({CAN_CANCEL}) AS cancellable,
           jsonb_build_object(
            'id',r.id,'status',r.status,'graph',r.launch_snapshot#>'{{definition,graph}}','label',r.launch_snapshot->>'process_label',
            'workflow_id',r.launch_snapshot->>'workflow_id','start_event_id',r.launch_snapshot->>'start_event_id',
            'definition_revision',r.launch_snapshot#>'{{definition,revision}}','data',r.data,'data_revision',r.data_revision,
            'output',r.output,'error',r.error_message,'error_code',r.error_code,
            'paused',COALESCE(r.engine_metadata#>'{{native,paused}}','false'),'breakpoints',COALESCE(r.engine_metadata#>'{{native,breakpoints}}','[]'),
            'debugger_revision',COALESCE(r.engine_metadata#>'{{native,debugger_revision}}','0'),
            'duration_seconds',greatest(0,extract(epoch from COALESCE(r.finished_at,now())-r.created_at))
           ) AS view
         FROM public.process_runs r JOIN public.process_definitions d ON d.id=r.process_id
         {SHARE_CONFIG}
         WHERE r.id=$1 AND r.engine_code='galaris' AND r.deleted_at IS NULL AND d.deleted_at IS NULL AND d.code IS NOT NULL
           AND r.launch_snapshot->>'calendar_dispatch_runtime'='rust'
           AND r.engine_metadata#>>'{{native,execution_profile}}'=$6
           AND {NATIVE_ACL}",
    ))
    .bind(id)
    .bind(actor.user.id)
    .bind(global)
    .bind(as_agent)
    .bind(admin)
    .bind(PROFILE)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, "Internal run not found"))?;
    Ok((tx, row))
}

const NODES: &str =
    "SELECT jsonb_build_object('id',id,'node_key',node_key,'status',status,'started_at',started_at,
       'finished_at',finished_at,'output',output,'body_path',COALESCE(context->'body_path','[]'),'iteration',NULL)
     FROM public.process_node_runs WHERE run_id=$1";

async fn frontier(db: &mut PgConnection, id: Uuid) -> Result<Vec<Value>, sqlx::Error> {
    // The local admission profile has at most 128 nodes and never revisits any.
    sqlx::query_scalar(&format!("{NODES} ORDER BY admission_order,id LIMIT 128"))
        .bind(id)
        .fetch_all(db)
        .await
}

async fn inspect(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    Query(query): Query<Filters>,
) -> Result<Json<Value>, ApiError> {
    let offset = offset(&query)?;
    let (mut tx, mut run) = context(&state, &actor, &headers, id, query.agent_id).await?;
    let active = matches!(run.status.as_str(), "queued" | "running");
    let paused = run.view["paused"].as_bool().unwrap_or(false);
    let can_control = active && !run.stopping && run.writable
        && authorize::check_any_in(&mut *tx, &actor, CONTROL).await?;
    let available_actions: &[&str] = match (can_control, paused, run.cancellable) {
        (false, _, _) => &[],
        (true, true, true) => &["resume", "step", "cancel"],
        (true, true, false) => &["resume", "step"],
        (true, false, true) => &["pause", "cancel"],
        (true, false, false) => &["pause"],
    };
    let phase = if active && run.stopping {
        "cancelling"
    } else if active && paused {
        "paused"
    } else {
        &run.status
    };
    let all = frontier(&mut tx, id).await?;
    let events: Vec<Value> = sqlx::query_scalar(
      "SELECT jsonb_build_object('id',id,'type',event_type,'payload',payload)
       FROM public.process_run_events WHERE run_id=$1 AND id>$2 AND event_type<>'run.inputs.provenance'
       ORDER BY id LIMIT $3",
    ).bind(id).bind(query.after_event).bind(query.page_size).fetch_all(&mut *tx).await?;
    let mut statuses = Map::new();
    let mut counts = std::collections::BTreeMap::new();
    let mut activities = Vec::new();
    for node in &all {
        if let (Some(key), Some(status)) = (node["node_key"].as_str(), node["status"].as_str()) {
            statuses.insert(key.to_owned(), json!(status));
            *counts.entry(status).or_insert(0_u32) += 1;
            if status == "ready" {
                activities.push(json!({"kind":"ready","occurrence_id":node["id"],"node_key":key,"body_path":[],"since":run.last_activity}));
            }
        }
    }
    let count = |key| counts.get(key).copied().unwrap_or_default();
    let response = run.view.as_object_mut().ok_or_else(ApiError::internal)?;
    response.extend([
        ("can_control".into(),json!(can_control)),("node_statuses".into(),Value::Object(statuses)),
        ("retry_options".into(),Value::Null),("parent_run_id".into(),Value::Null),
        ("data_uri".into(),json!(format!("galaris://processes/runs/{id}/data"))),
        ("attachments_uri".into(),json!(format!("galaris://processes/runs/{id}/attachments/"))),("files".into(),json!([])),
        ("page".into(),json!(query.page)),("page_size".into(),json!(query.page_size)),("total".into(),json!(all.len())),
        ("event_cursor".into(),events.last().map(|event|event["id"].clone()).unwrap_or_else(|| json!(query.after_event))),
        ("events".into(),json!(events)),
        ("operational".into(),json!({"phase":phase,"last_activity_at":run.last_activity,
            "activities":activities,"activities_truncated":false,"blocker":null,"input_preparation":null,
            "available_actions":available_actions,"progress":{"occurrences":all.len(),"completed":count("success"),
              "failed":count("error"),"ready":count("ready"),"cancelled":count("cancelled"),"active":0}})),
        ("nodes".into(),json!(all.into_iter().skip(usize::try_from(offset).unwrap_or(usize::MAX)).take(query.page_size as usize).collect::<Vec<_>>())),
    ]);
    tx.commit().await?;
    Ok(Json(run.view))
}

async fn node(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path((run, id)): Path<(Uuid, Uuid)>,
    Query(agent): Query<Agent>,
) -> Result<Json<Value>, ApiError> {
    let (mut tx, _) = context(&state, &actor, &headers, run, agent.agent_id).await?;
    let mut node: Value = sqlx::query_scalar(&format!("{NODES} AND id=$2"))
        .bind(run)
        .bind(id)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, "Node occurrence not found"))?;
    node["attempts"] = json!([]);
    tx.commit().await?;
    Ok(Json(node))
}

async fn activity(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path((run, key)): Path<(Uuid, String)>,
    Query(query): Query<Filters>,
    RawQuery(raw): RawQuery,
) -> Result<Json<Value>, ApiError> {
    let offset = offset(&query)?;
    let (mut tx, _) = context(&state, &actor, &headers, run, query.agent_id).await?;
    let root_scope = !url::form_urlencoded::parse(raw.as_deref().unwrap_or("").as_bytes())
        .any(|(name, _)| name == "body_path");
    let all = frontier(&mut tx, run).await?;
    let matching: Vec<_> = all
        .into_iter()
        .filter(|node| root_scope && node["node_key"] == key)
        .collect();
    let total = matching.len();
    let items = matching
        .into_iter()
        .skip(usize::try_from(offset).unwrap_or(usize::MAX))
        .take(query.page_size as usize)
        .collect::<Vec<_>>();
    tx.commit().await?;
    Ok(Json(
        json!({"items":items,"total":total,"page":query.page,"page_size":query.page_size}),
    ))
}

async fn children(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    Query(query): Query<Filters>,
) -> Result<Json<Value>, ApiError> {
    offset(&query)?;
    let (tx, _) = context(&state, &actor, &headers, id, query.agent_id).await?;
    tx.commit().await?;
    // The local profile rejects call activities, so there are no child runs.
    Ok(Json(
        json!({"items":[],"total":0,"page":query.page,"page_size":query.page_size}),
    ))
}

async fn metrics(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    Query(agent): Query<Agent>,
) -> Result<Json<Value>, ApiError> {
    let (mut tx, run) = context(&state, &actor, &headers, id, agent.agent_id).await?;
    // A local transition makes no model calls. The time spent in the run
    // and each occurrence still comes from their durable timestamps.
    let duration = run.view["duration_seconds"].clone();
    let activity: Vec<(Uuid, String, Option<f64>)> = sqlx::query_as(
        "SELECT id,node_key,extract(epoch from finished_at-started_at)::float8
         FROM public.process_node_runs WHERE run_id=$1 ORDER BY admission_order,id LIMIT 128",
    )
    .bind(id)
    .fetch_all(&mut *tx)
    .await?;
    tx.commit().await?;
    let accounting = |duration: Value| {
        json!({"calls":0,"cost":0,"inference_cost":0,"tokens":0,
        "estimated_calls":0,"duration_seconds":duration})
    };
    let mut nodes = Map::new();
    let mut occurrences = Map::new();
    for (id, key, duration) in activity {
        let cost = accounting(json!(duration));
        nodes.insert(key.clone(), cost.clone());
        occurrences.insert(
            id.to_string(),
            json!({"node_key":key,"direct":cost,"inclusive":cost,
            "duration_seconds":duration}),
        );
    }
    Ok(Json(
        json!({"direct":accounting(duration.clone()),"inclusive":accounting(duration),
        "nodes":nodes,"occurrences":occurrences,"tasks":{},"partial":false}),
    ))
}
