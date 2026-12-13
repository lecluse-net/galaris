//! A human restart launches the current saved definition. Only the original
//! start inputs cross the revision boundary, never the final execution data.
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
    metrics, native_launch, run_access::NATIVE_WRITE_ACL, sharing_router::definition_access,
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
    parent_run_id: Option<Uuid>,
}

fn invalid(message: &'static str) -> ApiError {
    ApiError::new(StatusCode::UNPROCESSABLE_ENTITY, message)
}

impl Source {
    fn inputs(&self) -> Result<Map<String, Value>, ApiError> {
        let snapshot = &self.launch_snapshot;
        if !matches!(self.status.as_str(), "error" | "cancelled" | "success") {
            return Err(invalid("Only a terminal run can be retried"));
        }
        if !snapshot["compensation_source"].is_null() {
            return Err(invalid(
                "A BPMN compensation is launched by its calling process",
            ));
        }
        if self.parent_run_id.is_some()
            || snapshot["workflow_id"] != self.code
            || snapshot["input"] != self.input
            || !self.input.is_object()
            || (!snapshot["files"].is_null()
                && !snapshot["files"].as_array().is_some_and(Vec::is_empty))
            || (!snapshot["actor_assignments"].is_null()
                && !snapshot["actor_assignments"]
                    .as_object()
                    .is_some_and(Map::is_empty))
            || [
                "called_process",
                "start_message",
                "start_signal",
                "parallel_start_receipts",
                "bpmn_participant",
                "start_message_route",
                "retry_checkpoint",
            ]
            .iter()
            .any(|key| !snapshot[*key].is_null())
        {
            return Err(invalid("The original launch context cannot be restarted"));
        }
        // Historical Python snapshots contain extra fields and may describe
        // activities since removed from the current revision. Only consult
        // their start declaration. Admission compiles the new executable.
        let graph = &snapshot["definition"]["graph"];
        let unsupported = || invalid("Unsupported frozen Process definition");
        if graph["schema_version"] == "galaris.bpmn/v1" {
            return self.input.as_object().cloned().ok_or_else(unsupported);
        }
        if graph["schema_version"] != "galaris.bpmn/v2" || !graph["io_specification"].is_null() {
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
        let fields = match &start["inputs"] {
            Value::Null => &[][..],
            Value::Array(names) => names.as_slice(),
            _ => return Err(unsupported()),
        };
        let mut input = Map::new();
        for field in fields {
            let name = field.as_str().ok_or_else(unsupported)?;
            if let Some(value) = self.input.get(name) {
                input.insert(name.to_owned(), value.clone());
            }
        }
        Ok(input)
    }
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
    let source: Source = sqlx::query_as(
        "SELECT r.process_id,r.launcher_agent_id,r.status,r.input,r.launch_snapshot,r.parent_run_id,d.code
         FROM public.process_runs r JOIN public.process_definitions d ON d.id=r.process_id
         WHERE r.id=$1 AND r.deleted_at IS NULL AND r.engine_code='galaris'
           AND d.deleted_at IS NULL AND d.code IS NOT NULL FOR SHARE OF r,d"
    ).bind(id).fetch_optional(&mut *tx).await?
        .ok_or_else(||ApiError::new(StatusCode::NOT_FOUND,"Internal run not found"))?;
    definition_access(&mut tx, &source.code, &actor, NATIVE_WRITE_ACL).await?;
    if matches!(request.mode, Mode::Continue) {
        // A safe checkpoint requires a failed code, REST or tool activity.
        // None is executable by the deterministic profile. Never restart
        // earlier activities as a substitute for a reviewed continuation.
        return Err(invalid(
            "This run no longer has a safe continuation on the reviewed revision",
        ));
    }
    let input = source.inputs()?;
    let agent = source.launcher_agent_id;
    let (definition, row, archived) =
        native_launch::authorize_launch(&mut tx, &actor, &headers, &source.code, agent).await?;
    if definition != source.process_id || row.workflow != source.code {
        return Err(invalid("The original Process definition has changed"));
    }
    let key = request
        .command_key
        .map(|command| format!("retry:{id}:restart:{command}"));
    let receipt = native_launch::admit(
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
