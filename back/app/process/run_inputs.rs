//! Human contribution to a reserved native Process. The run lock serializes
//! collectors, cancellation, release, and duplicate start requests.
use super::{
    bpmn_linear_compiler::call_profile,
    execution_plan::Plan,
    native_launch,
    realtime::{self, Status},
    scheduled_admission::{PROFILE, event},
    run_access::{Access, require_run},
};
use crate::core::{
    http::{ApiError, AppState},
    user::Actor,
};
use axum::{
    Json, Router,
    extract::{Path, State, rejection::JsonRejection},
    http::{HeaderMap, StatusCode},
    routing::patch,
};
use serde::Deserialize;
use serde_json::{Map, Value, json};
use sqlx::{Postgres, Transaction};
use uuid::Uuid;
use std::collections::{BTreeMap, BTreeSet};

mod apply;
#[cfg(all(test, target_os = "linux"))]
#[path = "tests/run_inputs/mod.rs"]
mod tests;
#[cfg(target_os = "linux")]
mod upload;

pub(super) fn routes() -> Router<AppState> {
    let app = Router::new().route(
        "/api/processes/internal/runs/{id}/inputs",
        patch(contribute),
    );
    #[cfg(target_os = "linux")]
    let app = app.merge(upload::routes(crate::core::storage::configured_file_root()));
    app
}
type Tx<'a> = Transaction<'a, Postgres>;
fn bad(message: &'static str) -> ApiError {
    ApiError::new(StatusCode::UNPROCESSABLE_ENTITY, message)
}
fn conflict(message: &'static str) -> ApiError {
    ApiError::new(StatusCode::CONFLICT, message)
}
fn unavailable() -> ApiError {
    ApiError::new(StatusCode::FORBIDDEN, "This process is no longer available")
}
fn unsupported() -> ApiError {
    bad("Unsupported Process input preparation")
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Contribution {
    expected_revision: i32,
    #[serde(default)]
    values: Map<String, Value>,
    #[serde(default)]
    start: bool,
}
#[derive(sqlx::FromRow)]
struct Run {
    id: Uuid,
    process_id: i32,
    launcher_agent_id: i32,
    status: String,
    data_revision: i32,
    launch_snapshot: Value,
    engine_metadata: Value,
    input: Value,
    data: Value,
    input_provenance: Value,
    admitted: bool,
}
impl Run {
    fn response(&self) -> Value {
        json!({"id":self.id,"status":self.status,"data":self.data,"revision":self.data_revision})
    }
    fn waiting(&self) -> bool {
        self.status == "waiting"
            && matches!(
                self.engine_metadata["input_preparation"]["status"].as_str(),
                Some("collecting" | "ready")
            )
    }
}
async fn locked(
    tx: &mut Tx<'_>,
    actor: &Actor,
    headers: &HeaderMap,
    id: Uuid,
    expected: i32,
) -> Result<Run, ApiError> {
    if expected < 1 {
        return Err(bad("Invalid input revision"));
    }
    actor.lock_identity(tx, headers).await?;
    let grants = super::run_access::Grants::lock_execution(tx, actor.user.id, actor.role_id).await?;
    let access = grants.require_run(tx, actor, headers, id, None, Access::Control).await?;
    let run:Run=sqlx::query_as(
        "SELECT id,process_id,launcher_agent_id,status,data_revision,launch_snapshot,engine_metadata,input,data,input_provenance,
           EXISTS(SELECT FROM public.process_start_jobs j WHERE j.run_id=r.id) OR EXISTS(SELECT FROM public.process_node_runs n WHERE n.run_id=r.id) AS admitted
         FROM public.process_runs r WHERE id=$1 AND deleted_at IS NULL AND engine_code='galaris' FOR UPDATE OF r")
        .bind(id).fetch_optional(&mut **tx).await?.ok_or_else(unavailable)?;
    if !crate::app::agent::lock_managed(tx, run.launcher_agent_id, actor.user.id, access.global).await? {
        return Err(unavailable())
    }
    if run.waiting()
        && (run.data_revision != expected
            || run.admitted
            || run.engine_metadata["native"]["cancel_requested"] == true)
    {
        return Err(conflict("Process inputs changed; refresh before saving"));
    }
    Ok(run)
}

struct Draft {
    run: Run,
    names: Vec<String>,
    variables: Vec<Value>,
    plan: Option<Plan>,
    changed: bool,
}
async fn draft(
    tx: &mut Tx<'_>,
    actor: &Actor,
    headers: &HeaderMap,
    mut run: Run,
) -> Result<Draft, ApiError> {
    if !run.waiting() {
        return Err(conflict("This run no longer accepts input contributions"));
    }
    let agent = run.launcher_agent_id;
    require_run(
        tx,
        actor,
        headers,
        run.id,
        Some(agent),
        Access::LaunchAsAgent,
    )
    .await?;
    let snapshot = &mut run.launch_snapshot;
    let code = snapshot["workflow_id"].as_str().ok_or_else(unsupported)?;
    let (definition, row, archived) =
        native_launch::authorize_launch(tx, actor, headers, code, agent).await?;
    if archived || definition != run.process_id || row.engine != "galaris" || row.workflow != code {
        return Err(unavailable());
    }
    let xml = row.xml.ok_or_else(unavailable)?;
    let revised = snapshot["definition"]["revision"] != row.revision;
    if !revised && snapshot["definition"]["xml"] != xml {
        return Err(conflict("Process definition changed"));
    }
    let conversation = native_launch::with_dossier(snapshot);
    if conversation && snapshot["native_participant"] != actor.user.id {
        return Err(unavailable());
    }
    // Chat and the run panel share one reservation. Authorize the current
    // definition above, but keep the variables and route already reserved.
    let xml = if conversation {
        snapshot["definition"]["xml"]
            .as_str()
            .ok_or_else(unsupported)?
    } else {
        &xml
    };
    let changed = revised && !conversation;
    let selection = super::signal_starts::projection::select(
        xml,
        snapshot["start_event_id"].as_str(),
        snapshot,
    )
    .map_err(|_| unsupported())?;
    let (start, names, variables) = call_profile::inputs(&selection.xml).ok_or_else(unsupported)?;
    if snapshot["start_event_id"]
        .as_str()
        .is_some_and(|id| id != start)
    {
        return Err(unsupported());
    }
    let roles = snapshot["actor_assignments"]
        .as_object()
        .or_else(|| snapshot["http_actor_assignments"].as_object());
    let mut graph = selection.graph();
    if let Some(graph) = &mut graph {
        native_launch::assign(graph, roles).ok_or_else(unsupported)?;
    }
    let plan = graph.as_ref().and_then(|graph| {
        if conversation {
            Plan::for_conversation(graph, agent, actor.user.id)
        } else {
            Plan::for_run_inputs(graph, run.id, agent, actor.user.id)
        }
    });
    if let Some(plan) = &plan {
        if plan.start != start || names.iter().ne(plan.selected_inputs()) {
            return Err(unsupported());
        }
    } else if conversation {
        return Err(unsupported());
    }
    // Typed contributions can be collected even when no worker can execute
    // this revision yet. Release still requires a runnable, authorized plan.
    if !conversation {
        if let Some(graph) = graph {
            snapshot["definition"] = json!({"xml":xml,"graph":graph,"revision":row.revision});
        } else if changed || snapshot["definition"]["graph"]["variables"] != json!(variables) {
            return Err(unsupported());
        }
        snapshot["process_label"] = json!(row.label);
    }
    Ok(Draft {
        run,
        names,
        variables,
        plan,
        changed,
    })
}

async fn contribute(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    body: Result<Json<Contribution>, JsonRejection>,
) -> Result<Json<Value>, ApiError> {
    let Json(input) = body.map_err(|_| bad("Invalid input contribution"))?;
    let mut tx = state.pool.begin().await?;
    let run = locked(&mut tx, &actor, &headers, id, input.expected_revision).await?;
    let receipt = input.start.then(|| apply::receipt(&input, actor.user.id));
    if let Some(expected) = &receipt
        && !run.waiting()
    {
        if run.engine_metadata["input_preparation"]["human_start"] != *expected {
            return Err(conflict("This run has already been released"));
        }
        tx.commit().await?;
        return Ok(Json(run.response()));
    }
    let editable = draft(&mut tx, &actor, &headers, run).await?;
    let result = editable
        .apply(&mut tx, &actor, input.values, receipt)
        .await?;
    tx.commit().await?;
    Ok(Json(result))
}

pub(super) async fn attachments(
    db: &mut sqlx::PgConnection,
    run: Uuid,
    uris: &BTreeSet<String>,
) -> Result<BTreeMap<String, Value>, sqlx::Error> {
    if uris.is_empty() {
        return Ok(BTreeMap::new());
    }
    // A scalar equality lets PostgreSQL use the exact (run_id,uri) key
    // even with a generic prepared plan. Batch distinct references once.
    let predicate = if uris.len() == 1 {
        "($2::text[])[1]"
    } else {
        "ANY($2)"
    };
    let sql = format!(
        "SELECT l.uri,f.media_type,f.sha256 FROM public.process_run_files l JOIN public.files f ON f.id=l.file_id
          WHERE l.run_id=$1 AND l.uri={predicate} AND l.deleted_at IS NULL AND f.deleted_at IS NULL AND f.purged_at IS NULL
          AND l.uri='galaris://processes/runs/'||l.run_id::text||'/attachments/'||f.id::text
          AND f.backend='disk' AND f.storage_key=left(f.id::text,2)||'/'||substr(f.id::text,3,2)||'/'||f.id::text
          FOR SHARE OF l,f");
    let rows = sqlx::query_as::<_, (String, String, String)>(sqlx::AssertSqlSafe(sql.as_str()))
        .bind(run)
        .bind(uris.iter().collect::<Vec<_>>())
        .fetch_all(db)
        .await?;
    Ok(rows
        .into_iter()
        .map(|(uri, media, digest)| (uri, json!({"media_type":media,"checksum":digest})))
        .collect())
}

pub(super) fn media_matches(declaration: &Value, media: &str) -> bool {
    let actual = media
        .split(';')
        .next()
        .unwrap_or_default()
        .trim()
        .to_ascii_lowercase();
    declaration["mime_type"].as_str().is_none_or(|expected| {
        expected == actual
            || expected.ends_with("/*") && actual.starts_with(&expected[..expected.len() - 1])
    })
}

/// Resolve only references already selected by the caller or returned
/// by an authorized activity. No remote I/O under the run lock.
pub(super) async fn resource_sources(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    run: Uuid,
    agent: i32,
    user: i32,
    role: Option<i32>,
    refs: &BTreeSet<String>,
) -> Result<BTreeMap<String, Value>, sqlx::Error> {
    let mut live = attachments(tx, run, refs).await?;
    if refs.len() == live.len() {
        return Ok(live);
    }
    if crate::app::agent::lock_active_manager(tx, agent).await? != Some(user) {
        return Ok(live);
    }
    for uri in refs
        .iter()
        .filter(|uri| !live.contains_key(*uri))
        .cloned()
        .collect::<Vec<_>>()
    {
        if let Some(info) =
            crate::app::document::work_files::process_metadata(tx, user, role, agent, &uri).await?
        {
            live.insert(uri, info);
        }
    }
    #[cfg(target_os = "linux")]
    {
        use crate::app::file_share;
        let ids = refs
            .iter()
            .filter_map(|uri| file_share::managed::file_id(uri))
            .collect::<Vec<_>>();
        if !ids.is_empty() {
            let metadata = file_share::managed_metadata(tx, agent, &ids)
                .await
                .map_err(|_| sqlx::Error::Protocol("Cannot resolve Process attachments".into()))?;
            for uri in refs {
                if let Some(file) = file_share::managed::file_id(uri)
                    && let Some((_, media, _)) = metadata.get(&file)
                {
                    live.insert(uri.to_owned(), json!({"media_type":media}));
                }
            }
        }
    }
    Ok(live)
}

pub(super) async fn verify_resources(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    run: Uuid,
    agent: i32,
    fields: &[Value],
    values: &Map<String, Value>,
) -> Result<bool, sqlx::Error> {
    use super::mcp::preparation::collection;
    let refs = collection::references(fields, values);
    if refs.is_empty() {
        return Ok(true);
    }
    let owner:Option<(i32,Option<i32>)>=sqlx::query_as(
        "SELECT coalesce(requester_user_id,(launch_snapshot->>'import_owner')::integer,
           (launch_snapshot->>'native_work_requester')::integer, (launch_snapshot->>'native_participant')::integer),
          (launch_snapshot->>'http_role_id')::integer FROM public.process_runs
          WHERE id=$1 AND deleted_at IS NULL AND (requester_user_id IS NOT NULL OR launch_snapshot ?| ARRAY['import_owner','native_work_requester','native_participant']) FOR SHARE")
        .bind(run).fetch_optional(&mut **tx).await?;
    let Some((user, role)) = owner else {
        return Ok(false);
    };
    let live = resource_sources(tx, run, agent, user, role, &refs).await?;
    let mut issues = Map::new();
    collection::validate_sources(fields, &mut values.clone(), &live, None, &mut issues);
    Ok(issues.is_empty())
}
