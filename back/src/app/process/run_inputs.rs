//! Human contribution to a reserved native Process. The run lock serializes
//! collectors, cancellation, release, and duplicate start requests.
use super::{
    bpmn_linear_compiler::call_profile,
    execution_plan::Plan,
    native_launch,
    realtime::{self, Status},
    scheduled_admission::{PROFILE, event},
    variable_history::{Access, require_run},
};
use crate::core::{
    authorize,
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

mod apply;
#[cfg(all(test, target_os = "linux"))]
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
    require_run(tx, actor, headers, id, None, Access::Control).await?;
    let run:Run=sqlx::query_as(
        "SELECT id,process_id,launcher_agent_id,status,data_revision,launch_snapshot,engine_metadata,input,data,input_provenance,
           EXISTS(SELECT FROM public.process_start_jobs j WHERE j.run_id=r.id) OR EXISTS(SELECT FROM public.process_node_runs n WHERE n.run_id=r.id) AS admitted
         FROM public.process_runs r WHERE id=$1 AND deleted_at IS NULL AND engine_code='galaris' FOR UPDATE OF r")
        .bind(id).fetch_optional(&mut **tx).await?.ok_or_else(unavailable)?;
    let global = authorize::check_any_in(&mut **tx, actor, &["AGENT_MANAGE_ALL"]).await?;
    if sqlx::query_scalar::<_,i32>("SELECT id FROM public.agents WHERE id=$1 AND deleted_at IS NULL AND (user_id=$2 OR $3) FOR SHARE")
        .bind(run.launcher_agent_id).bind(actor.user.id).bind(global).fetch_optional(&mut **tx).await?.is_none(){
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
    let changed = snapshot["definition"]["revision"] != row.revision;
    if !changed && snapshot["definition"]["xml"] != xml {
        return Err(conflict("Process definition changed"));
    }
    let (start, names, variables) = call_profile::inputs(&xml).ok_or_else(unsupported)?;
    if variables.iter().any(|field| {
        !matches!(
            field["type"].as_str(),
            Some("int" | "bool" | "string" | "File")
        )
    }) {
        return Err(unsupported());
    }
    if snapshot["start_event_id"]
        .as_str()
        .is_some_and(|id| id != start)
        || snapshot["actor_assignments"]
            .as_object()
            .is_some_and(|a| !a.is_empty())
    {
        return Err(unsupported());
    }
    let plan = if let Some((plan, graph)) = Plan::compile_with_files(&xml, run.id) {
        if graph["schema_version"] != "galaris.bpmn/v2"
            || graph["actors"].as_array().is_some_and(|a| !a.is_empty())
        {
            return Err(unsupported());
        }
        snapshot["definition"] = json!({"xml":xml,"graph":graph,"revision":row.revision});
        Some(plan)
    } else {
        // Collection may include a File in a historical run. Keep its exact
        // graph and refuse release until the worker supports the whole plan.
        if changed || snapshot["definition"]["graph"]["variables"] != json!(variables) {
            return Err(unsupported());
        }
        None
    };
    snapshot["process_label"] = json!(row.label);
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

async fn attachment(
    db: &mut sqlx::PgConnection,
    run: Uuid,
    uri: &str,
) -> Result<Option<(String, String)>, sqlx::Error> {
    sqlx::query_as(
        "SELECT f.media_type,f.sha256 FROM public.process_run_files l JOIN public.files f ON f.id=l.file_id
          WHERE l.run_id=$1 AND l.uri=$2 AND l.deleted_at IS NULL AND f.deleted_at IS NULL AND f.purged_at IS NULL
          AND l.uri='galaris://processes/runs/'||l.run_id::text||'/attachments/'||f.id::text
          AND f.backend='disk' AND f.storage_key=left(f.id::text,2)||'/'||substr(f.id::text,3,2)||'/'||f.id::text
          FOR SHARE OF l,f")
        .bind(run).bind(uri).fetch_optional(db).await
}

fn media_matches(declaration: &Value, media: &str) -> bool {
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

pub(super) async fn verify_files(
    db: &mut sqlx::PgConnection,
    run: Uuid,
    graph: &Value,
    input: &Value,
) -> Result<bool, sqlx::Error> {
    let Some(variables) = graph["variables"].as_array() else {
        return Ok(false);
    };
    for declaration in variables {
        if declaration["type"] != "File" {
            continue;
        }
        let Some(name) = declaration["name"].as_str() else {
            return Ok(false);
        };
        let value = &input[name];
        if value["type"] != "File" {
            return Ok(false);
        }
        if value["value"].is_null() && declaration["nullable"] == true {
            continue;
        }
        let Some(uri) = value["value"].as_str() else {
            return Ok(false);
        };
        let Some((media, _)) = attachment(db, run, uri).await? else {
            return Ok(false);
        };
        if !media_matches(declaration, &media) {
            return Ok(false);
        }
    }
    Ok(true)
}
