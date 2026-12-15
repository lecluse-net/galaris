//! Browser inspection of persisted native runs, including existing Calendar schedules.

use axum::{
    Json, Router,
    extract::{Path, Query, State, rejection::{PathRejection, QueryRejection}},
    http::{HeaderMap, StatusCode, header},
    response::IntoResponse,
    routing::get,
};
use serde::Deserialize;
use serde_json::{Value, json};
use sqlx::{FromRow, PgConnection};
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

mod files;
mod operational;
pub(super) mod retry;
#[cfg(test)]
mod tests;
#[cfg(test)]
pub(super) use tests::verify;

const READ: &[&str] = &["PROCESS_READ", "PROCESS_EDIT", "PROCESS_ADMIN"];

pub(super) fn profile_routes() -> Router<AppState> {
    Router::new()
        .route(
            "/api/processes/internal/decision-models",
            get(decision_models),
        )
        .route("/api/processes/internal/llm-profiles", get(llm_profiles))
}

pub(super) fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/processes/internal/runs/{id}", get(inspect))
}

async fn decision_models(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
) -> Result<Json<Vec<Value>>, ApiError> {
    authorize::require_any(&state.pool, &actor, &headers, READ).await?;
    let mut db = state.pool.acquire().await?;
    Ok(Json(
        crate::app::llm::process::decision_models(&mut db).await?,
    ))
}

async fn llm_profiles(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
) -> Result<Json<Value>, ApiError> {
    authorize::require_any(&state.pool, &actor, &headers, READ).await?;
    let mut tx = state.pool.begin().await?;
    sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ, READ ONLY")
        .execute(&mut *tx)
        .await?;
    let options = crate::app::llm::process::profiles(&mut tx).await?;
    tx.commit().await?;
    Ok(Json(options))
}

#[derive(Deserialize)]
struct Filters {
    #[serde(default = "first")]
    page: i64,
    #[serde(default = "page_size")]
    page_size: i64,
    #[serde(default)]
    after_event: i64,
    agent_id: Option<i32>,
}

fn first() -> i64 {
    1
}
fn page_size() -> i64 {
    50
}

fn offset(query: &Filters) -> Result<i64, ApiError> {
    if query.page < 1 || !(1..=500).contains(&query.page_size) || query.after_event < 0 || query.agent_id.is_some_and(|id| id <= 0) {
        return Err(ApiError::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            "Invalid Process run pagination",
        ));
    }
    Ok((query.page - 1).saturating_mul(query.page_size))
}


#[derive(FromRow)]
struct RunView {
    status: String,
    view: Option<Value>,
    children: Vec<Uuid>,
    writable: bool,
    can_read_definition: bool,
    global: bool,
    admin: bool,
    local_runtime: bool,
    local_control: bool,
}

async fn context(
    db: &mut PgConnection,
    actor: &Actor,
    headers: &HeaderMap,
    id: Uuid,
    agent: Option<i32>,
) -> Result<RunView, ApiError> {
    if !authorize::check_any_in(&mut *db, actor, READ).await? {
        return Err(authorize::missing_privileges(headers, READ));
    }
    let global = authorize::check_any_in(&mut *db, actor, &["AGENT_MANAGE_ALL"]).await?;
    let admin = agent.is_none()
        && authorize::check_any_in(&mut *db, actor, &["PROCESS_ADMIN"]).await?;
    if let Some(agent) = agent {
        let managed: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT FROM public.agents
             WHERE id=$1 AND deleted_at IS NULL AND (user_id=$2 OR $3))",
        )
        .bind(agent)
        .bind(actor.user.id)
        .bind(global)
        .fetch_one(&mut *db)
        .await?;
        if !managed {
            return Err(ApiError::new(
                StatusCode::FORBIDDEN,
                "Agent not found in the current management scope.",
            ));
        }
    }

    // Only the run, its parent and its immediate children participate. Each
    // link needs its own ACL or a delegation covering that run's launcher.
    sqlx::query("SET LOCAL jit = off").execute(&mut *db).await?;
    let delegated = crate::app::services::process_administration_sql().replace("$1", "$4");
    let local = "coalesce((r.launch_snapshot->>'calendar_dispatch_runtime'='rust'
                  OR r.launch_snapshot->>'mcp_dispatch_runtime'='rust'
                  OR r.launch_snapshot->>'http_dispatch_runtime'='rust')
                  AND r.engine_metadata#>>'{native,execution_profile}'=$6, false)";
    sqlx::query_as(&format!(
        "{PRINCIPALS}, scope AS (
            SELECT r.id,r.parent_run_id,
                   (d.deleted_at IS NULL AND d.code IS NOT NULL AND {NATIVE_ACL}) AS readable,
                   (d.deleted_at IS NULL AND d.code IS NOT NULL AND {NATIVE_WRITE_ACL}) AS writable,
                   ($4 IS NOT NULL AND permission.unambiguous AND permission.delegated) AS delegated
            FROM public.process_runs r
            LEFT JOIN public.process_definitions d ON d.id=r.process_id
            {SHARE_CONFIG}
            CROSS JOIN LATERAL ({delegated}) permission
            WHERE (r.id=$1 OR r.parent_run_id=$1 OR r.id=(
                SELECT parent_run_id FROM public.process_runs WHERE id=$1
            )) AND r.deleted_at IS NULL
         )
         SELECT r.status, $3 AS global, $5 AS admin, {local} AS local_runtime,
           CASE WHEN {local} THEN coalesce(
              (r.status IN ('queued','running') OR
               (r.status='waiting' AND r.launch_snapshot ? 'native_dossier'
                AND r.engine_metadata->'input_preparation' IS NOT NULL AND ({CAN_CANCEL})))
              AND (r.engine_metadata#>'{{native,cancel_requested}}') IS DISTINCT FROM 'true'::jsonb,
              false) ELSE false END AS local_control,
           coalesce(s.writable OR s.delegated,false) AS writable,
           coalesce(s.readable,false) AS can_read_definition,
           ARRAY(SELECT id FROM scope WHERE parent_run_id=r.id AND (readable OR delegated)) AS children,
           CASE WHEN s.readable OR s.delegated THEN jsonb_build_object(
            'id',r.id,'status',r.status,'graph',r.launch_snapshot#>'{{definition,graph}}',
            'label',coalesce(r.launch_snapshot->>'process_label',''),
            'workflow_id',r.launch_snapshot->>'workflow_id','start_event_id',r.launch_snapshot->>'start_event_id',
            'definition_revision',r.launch_snapshot#>'{{definition,revision}}','data',r.data,'data_revision',r.data_revision,
            'output',r.output,'error',r.error_message,'error_code',r.error_code,
            'paused',coalesce(r.engine_metadata#>'{{native,paused}}','false'),
            'breakpoints',coalesce(r.engine_metadata#>'{{native,breakpoints}}','[]'),
            'debugger_revision',coalesce(r.engine_metadata#>'{{native,debugger_revision}}','0'),
            'parent_run_id',(SELECT id FROM scope WHERE id=r.parent_run_id AND (readable OR delegated)),
            'duration_seconds',greatest(0,extract(epoch from coalesce(r.finished_at,now())-r.created_at))
           ) END AS view
         FROM public.process_runs r JOIN scope s ON s.id=r.id
         WHERE r.id=$1 AND r.engine_code='galaris'"
    ))
    .bind(id)
    .bind(actor.user.id)
    .bind(global)
    .bind(agent)
    .bind(admin)
    .bind(PROFILE)
    .fetch_optional(db)
    .await?
    .ok_or_else(not_found)
}

fn not_found() -> ApiError {
    ApiError::new(StatusCode::NOT_FOUND, "Internal run not found")
}

async fn inspect(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    path: Result<Path<Uuid>, PathRejection>,
    filters: Result<Query<Filters>, QueryRejection>,
) -> Result<impl IntoResponse, ApiError> {
    let invalid = || ApiError::new(StatusCode::UNPROCESSABLE_ENTITY, "Invalid process run query");
    let Path(id) = path.map_err(|_| invalid())?;
    let Query(query) = filters.map_err(|_| invalid())?;
    let offset = offset(&query)?;
    let mut tx = state
        .pool
        .begin_with("BEGIN ISOLATION LEVEL REPEATABLE READ, READ ONLY")
        .await?;
    let run = context(&mut tx, &actor, &headers, id, query.agent_id).await?;
    let mut view = run.view.ok_or_else(|| {
        if run.local_runtime {
            not_found()
        } else {
            ApiError::new(StatusCode::FORBIDDEN, "Run access denied")
        }
    })?;
    // The local worker supports a narrower control profile. Its terminal
    // states and any in-flight cancellation must remain non-interactive.
    let can_control = run.writable && (!run.local_runtime ||
        (run.local_control && authorize::check_any_in(&mut *tx, &actor, CONTROL).await?));
    let (total, statuses): (i64, Value) = sqlx::query_as(
        "SELECT (SELECT count(*) FROM public.process_node_runs WHERE run_id=$1),
                coalesce(jsonb_object_agg(node_key,status),'{}'::jsonb)
         FROM (
             SELECT DISTINCT ON (node_key) node_key,status FROM public.process_node_runs
             WHERE run_id=$1 AND NOT (context ? 'multi_instance_child')
             ORDER BY node_key,admission_order DESC,id DESC
         ) latest",
    )
    .bind(id)
    .fetch_one(&mut *tx)
    .await?;
    let nodes: Vec<Value> = sqlx::query_scalar(
        "SELECT jsonb_build_object('id',id,'node_key',node_key,'status',status,'started_at',started_at,
            'finished_at',finished_at,'output',output,'body_path',coalesce(context->'body_path','[]'),
            'iteration',coalesce(context#>'{loop,index}',context->'foreach_index'))
         FROM public.process_node_runs WHERE run_id=$1
         ORDER BY admission_order,id LIMIT $2 OFFSET $3",
    )
    .bind(id)
    .bind(query.page_size)
    .bind(offset)
    .fetch_all(&mut *tx)
    .await?;
    let events: Vec<Value> = sqlx::query_scalar(
        "SELECT jsonb_build_object('id',id,'type',event_type,'payload',payload)
         FROM public.process_run_events WHERE run_id=$1 AND id>$2 AND event_type<>'run.inputs.provenance'
         ORDER BY id LIMIT $3",
    )
    .bind(id)
    .bind(query.after_event)
    .bind(query.page_size)
    .fetch_all(&mut *tx)
    .await?;
    view["retry_options"] = if can_control && matches!(run.status.as_str(), "error" | "cancelled") {
        retry::read(&mut tx, id, &view["graph"], run.can_read_definition).await?
    } else {
        Value::Null
    };
    if let Some(actors) = view.get_mut("graph")
        .and_then(|graph| graph.get_mut("actors"))
        .and_then(Value::as_array_mut)
    {
        actors.retain(|role| !matches!(role["id"].as_str(),
            Some("_launching_agent" | "_agent_manager" | "_conversation_participant")));
    }
    view["can_control"] = json!(can_control);
    view["node_statuses"] = statuses;
    view["data_uri"] = json!(format!("galaris://processes/runs/{id}/data"));
    view["attachments_uri"] = json!(format!("galaris://processes/runs/{id}/attachments/"));
    view["files"] = files::read(&mut tx, id, actor.user.id, run.global, query.agent_id, run.admin).await?;
    view["page"] = json!(query.page);
    view["page_size"] = json!(query.page_size);
    view["total"] = json!(total);
    view["event_cursor"] = events.last()
        .map(|event| event["id"].clone()).unwrap_or_else(|| json!(query.after_event));
    view["events"] = Value::Array(events);
    view["nodes"] = Value::Array(nodes);
    view["operational"] =
        operational::read(&mut tx, id, actor.user.id, can_control, &run.children).await?;
    tx.commit().await?;
    Ok(([(header::CACHE_CONTROL, "private, no-store")], Json(view)))
}
