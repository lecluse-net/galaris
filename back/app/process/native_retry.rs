//! A human restart launches the current saved definition. Only the original
//! start inputs cross the revision boundary, never the final execution data.
use crate::core::authorize::ActorGrants as _;
use axum::{
    Json, Router,
    body::Bytes,
    extract::{Path, State},
    http::{HeaderMap, StatusCode},
    routing::post,
};
use serde::Deserialize;
use serde_json::{Map, Value};
use uuid::Uuid;

use super::{
    metrics, native_launch, run_access::NATIVE_WRITE_ACL, definition_store::definition_access,
};
use crate::core::{
    http::{ApiError, AppState},
    user::Actor,
};

pub(super) fn routes() -> Router<AppState> {
    Router::new().route("/api/processes/internal/runs/{identity}/retry", post(retry))
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Mode {
    #[default]
    Restart,
    Continue,
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    #[serde(default)]
    mode: Mode,
    command_key: Option<Uuid>,
    revision: Option<i64>,
}

#[derive(sqlx::FromRow)]
struct Source {
    process_id: i32,
    launcher_agent_id: i32,
    code: String,
    status: String,
    input: Value,
    launch_snapshot: Value,
    uncertain: bool,
}

fn invalid(message: &'static str) -> ApiError {
    ApiError::new(StatusCode::UNPROCESSABLE_ENTITY, message)
}

impl Source {
    async fn lock(
        tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
        id: Uuid,
        actor: &Actor,
    ) -> Result<Self, ApiError> {
        let source: Source = sqlx::query_as(
            "SELECT r.process_id,r.launcher_agent_id,r.status,r.input,r.launch_snapshot,d.code,
              (r.error_code IS NOT DISTINCT FROM 'effect_outcome_unknown'
               OR r.error_code IS NOT DISTINCT FROM 'remote_python_stop_unconfirmed'
               OR r.engine_metadata#>'{native,python,uncertain}' IS NOT DISTINCT FROM 'true'::jsonb OR EXISTS (
                  SELECT FROM process_node_runs n JOIN process_node_attempts a ON a.node_run_id=n.id
                  WHERE n.run_id=r.id AND (n.status='unknown' OR a.status='started'))) AS uncertain
             FROM public.process_runs r JOIN public.process_definitions d ON d.id=r.process_id
             WHERE r.id=$1 AND r.deleted_at IS NULL AND r.engine_code='galaris'
               AND d.deleted_at IS NULL AND d.code IS NOT NULL FOR SHARE OF r,d"
        ).bind(id).fetch_optional(&mut **tx).await?
            .ok_or_else(||ApiError::new(StatusCode::NOT_FOUND,"Internal run not found"))?;
        definition_access(tx, &source.code, actor, NATIVE_WRITE_ACL).await?;
        Ok(source)
    }

    fn inputs(&self) -> Result<Map<String, Value>, ApiError> {
        let snapshot = &self.launch_snapshot;
        if self.uncertain {
            return Err(invalid("Reconcile the previous activity before retrying"));
        }
        if !matches!(self.status.as_str(), "error" | "cancelled" | "success") {
            return Err(invalid("Only a terminal run can be retried"));
        }
        if !snapshot["compensation_source"].is_null() {
            return Err(invalid(
                "A process compensation is launched by its calling process",
            ));
        }
        if snapshot["workflow_id"] != self.code
            || snapshot["input"] != self.input
            || !self.input.is_object()
            || (!snapshot["files"].is_null() && !snapshot["files"].is_array())
            || (!snapshot["actor_assignments"].is_null()
                && !snapshot["actor_assignments"].is_object())
        {
            return Err(invalid("The original launch context cannot be restarted"));
        }
        restart_inputs(snapshot, &self.input)
    }
}

/// Retain the triggering receipt, never the old authority or a parent
/// link. A retry of a called process is an independent launch and cannot
/// complete the former caller's activity a second time.
pub(super) fn restart_context(snapshot: &Value) -> Value {
    let mut context = Map::new();
    for field in [
        "start_message",
        "start_signal",
        "start_message_route",
        "parallel_start_receipts",
        "parallel_start_correlation",
        "start_parallel_gateway",
        "called_process",
        "bpmn_input_set",
    ] {
        if let Some(value) = snapshot.get(field).filter(|v| !v.is_null()) {
            context.insert(field.to_owned(), value.clone());
        }
    }
    if !snapshot["called_process"].is_null() || !snapshot["parallel_start_receipts"].is_null() {
        context.insert(
            "source_revision".into(),
            snapshot["definition"]["revision"].clone(),
        );
        if !snapshot["called_process"].is_null() {
            context.insert("source_xml".into(), snapshot["definition"]["xml"].clone());
        }
    }
    Value::Object(context)
}

pub(super) fn restore_entry(
    row: &mut super::scheduled_admission::Definition,
    context: &mut Value,
) -> Option<()> {
    if !context["parallel_start_receipts"].is_null() && context["source_revision"] != row.revision {
        return None;
    }
    if !context["called_process"].is_null() {
        let doc = roxmltree::Document::parse(context["source_xml"].as_str()?).ok()?;
        let source = doc.root_element();
        let process = super::bpmn_linear_compiler::selected_process(source)?;
        let xml = row.xml.as_deref()?;
        let current = roxmltree::Document::parse(xml).ok()?;
        if source.attribute("targetNamespace")
            != current.root_element().attribute("targetNamespace")
        {
            return None;
        }
        row.xml = Some(super::bpmn_linear_compiler::select_xml(
            xml,
            Some(process.attribute("id")?),
        )?);
    }
    if let Some(fields) = context.as_object_mut() {
        fields.remove("source_xml");
        fields.remove("source_revision");
    }
    Some(())
}

pub(super) fn restart_inputs(
    snapshot: &Value,
    original: &Value,
) -> Result<Map<String, Value>, ApiError> {
    // Historical Python snapshots contain extra fields and may describe
    // activities since removed from the current revision. Only consult
    // their start declaration. Admission compiles the new executable.
    if ["start_message", "start_signal", "parallel_start_receipts"]
        .iter()
        .any(|key| !snapshot[*key].is_null())
    {
        return Ok(Map::new());
    }
    let graph = &snapshot["definition"]["graph"];
    let unsupported = || invalid("Unsupported frozen Process definition");
    if graph["schema_version"] == "galaris.bpmn/v1" {
        return original.as_object().cloned().ok_or_else(unsupported);
    }
    if graph["schema_version"] != "galaris.bpmn/v2" {
        return Err(unsupported());
    }
    let mut starts = graph["nodes"]
        .as_array()
        .ok_or_else(unsupported)?
        .iter()
        .filter(|node| {
            node["kind"] == "start"
                && node["start_event"].is_null()
                && node["id"].is_string()
                && (snapshot["start_event_id"].is_null()
                    || node["id"] == snapshot["start_event_id"])
        });
    let start = starts.next().ok_or_else(unsupported)?;
    if starts.next().is_some() {
        return Err(unsupported());
    }
    let ports = &graph["io_specification"]["inputs"];
    let fields = match if ports.is_null() {
        &start["inputs"]
    } else {
        ports
    } {
        Value::Null => &[][..],
        Value::Array(names) => names.as_slice(),
        _ => return Err(unsupported()),
    };
    let mut input = Map::new();
    for field in fields {
        let name = field
            .as_str()
            .or_else(|| field["name"].as_str())
            .ok_or_else(unsupported)?;
        if let Some(value) = original.get(name) {
            input.insert(name.to_owned(), value.clone());
        }
    }
    Ok(input)
}

async fn retry(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    body: Bytes,
) -> Result<Json<Value>, ApiError> {
    let mut tx = state.pool.begin().await?;
    actor
        .lock_grant(&mut tx, &headers, &["PROCESS_LAUNCH", "PROCESS_ADMIN"])
        .await?;
    let request = if body.is_empty() || body.trim_ascii() == b"null" {
        Request::default()
    } else {
        if !body.trim_ascii_start().starts_with(b"{") {
            return Err(invalid("Invalid retry request"));
        }
        serde_json::from_slice::<Request>(&body).map_err(|_| invalid("Invalid retry request"))?
    };
    if request.revision.is_some_and(|n| n < 1) {
        return Err(invalid("Invalid Process revision"));
    }
    let source = Source::lock(&mut tx, id, &actor).await?;
    let (mode, review) = match request.mode {
        Mode::Restart => ("restart", None),
        Mode::Continue => (
            "continue",
            Some(Review {
                run: id,
                graph: &source.launch_snapshot["definition"]["graph"],
                revision: request.revision.ok_or_else(unsafe_checkpoint)?,
            }),
        ),
    };
    let input = super::launch_files::original(&source.launch_snapshot, source.inputs()?);
    let agent = source.launcher_agent_id;
    let (definition, row, archived) =
        native_launch::authorize_launch(&mut tx, &actor, &headers, &source.code, agent).await?;
    if definition != source.process_id || row.workflow != source.code {
        return Err(invalid("The original Process definition has changed"));
    }
    let key = request
        .command_key
        .map(|command| format!("retry:{id}:{mode}:{command}"));
    let receipt = native_launch::admit_in(
        &mut tx,
        &actor,
        agent,
        definition,
        row,
        &input,
        key.as_deref(),
        source.launch_snapshot["start_event_id"].as_str(),
        Some(id),
        archived,
        Some(&state),
        review,
        source.launch_snapshot["http_actor_assignments"]
            .as_object()
            .or_else(|| source.launch_snapshot["actor_assignments"].as_object())
            .filter(|map| !map.is_empty()),
        source.launch_snapshot["files"]
            .as_array()
            .map(Vec::as_slice)
            .unwrap_or_default(),
        source
            .launch_snapshot
            .get("bpmn_participant")
            .filter(|v| !v.is_null()),
    )
    .await?;
    // The launcher may have waited for a concurrent command. A read grant
    // permits launch but cannot replace the original run's control grant.
    definition_access(&mut tx, &source.code, &actor, NATIVE_WRITE_ACL).await?;
    tx.commit().await?;
    if !receipt.deduplicated {
        metrics::run_started(&source.code, "galaris");
    }
    Ok(receipt.response(&headers, &source.code).1)
}

pub(super) fn unsafe_checkpoint() -> ApiError {
    invalid("This run no longer has a safe continuation on the reviewed revision")
}

#[derive(Clone, Copy)]
pub(super) struct Review<'a> {
    run: Uuid,
    graph: &'a Value,
    pub(super) revision: i64,
}

impl Review<'_> {
    pub(super) async fn checkpoint(
        self,
        db: &mut sqlx::PgConnection,
        current: &Value,
    ) -> Result<Value, ApiError> {
        use super::scheduled_run_router::retry::{checkpoint, linear_path};
        // Lock the evidence until the new attempt and its receipt are committed.
        sqlx::query("SELECT id FROM process_node_runs WHERE run_id=$1 FOR SHARE")
            .bind(self.run)
            .execute(&mut *db)
            .await?;
        sqlx::query("SELECT a.id FROM process_node_runs n JOIN process_node_attempts a ON a.node_run_id=n.id
                     WHERE n.run_id=$1 FOR SHARE OF a")
            .bind(self.run).execute(&mut *db).await?;
        let proof = checkpoint(db, self.run, self.graph).await?;
        let path = linear_path(current).ok_or_else(unsafe_checkpoint)?;
        let index = path
            .iter()
            .position(|n| n["id"] == proof["node"])
            .ok_or_else(unsafe_checkpoint)?;
        let task = path[index];
        if proof["revision"] != self.revision
            || !matches!(task["kind"].as_str(), Some("rest" | "code"))
        {
            return Err(unsafe_checkpoint());
        }
        let values: Value = sqlx::query_scalar("SELECT context->'values' FROM process_node_runs
            WHERE run_id=$1 AND node_key=$2 AND status='error'")
            .bind(self.run).bind(task["id"].as_str().ok_or_else(unsafe_checkpoint)?)
            .fetch_optional(db).await?.ok_or_else(unsafe_checkpoint)?;
        let results = values
            .get("results")
            .cloned()
            .unwrap_or_else(|| serde_json::json!({}));
        if !results.is_object() || !values["data"].is_object() {
            return Err(unsafe_checkpoint());
        }
        Ok(
            serde_json::json!({"source_run":self.run,"node_key":task["id"],"revision":self.revision,
            "data":values["data"],"results":results}),
        )
    }
}
