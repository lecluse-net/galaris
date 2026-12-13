//! Replay an editor draft and its saved revision using only the supplied
//! activity answers. The comparison never creates a Process run or a Work.
use super::{bpmn_linear_compiler::validation, definition_write, lab_simulation, sharing_router};
use crate::core::{
    authorize,
    http::{ApiError, AppState},
    user::Actor,
};
use axum::{
    Json, Router,
    extract::{State, rejection::JsonRejection},
    http::{HeaderMap, StatusCode},
    routing::post,
};
use serde_json::{Value, json};
use std::collections::HashMap;

mod engine;
mod expressions;
pub(super) fn condition_valid(condition: &str) -> bool {
    expressions::valid(condition)
}
mod profile;
#[cfg(test)]
pub(super) mod tests;
mod values;

const EDIT: &[&str] = &["PROCESS_EDIT", "PROCESS_ADMIN"];
type Definitions = HashMap<String, Value>;

pub(super) fn routes() -> Router<AppState> {
    Router::new().route("/api/processes/internal/simulate", post(compare))
}

fn invalid() -> ApiError {
    ApiError::new(
        StatusCode::UNPROCESSABLE_ENTITY,
        "Invalid Process simulation or unsupported BPMN profile",
    )
}

fn list(value: &Value) -> &[Value] {
    value.as_array().map(Vec::as_slice).unwrap_or_default()
}

async fn compare(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    body: Result<Json<Value>, JsonRejection>,
) -> Result<Json<Value>, ApiError> {
    authorize::require_any(&state.pool, &actor, &headers, EDIT).await?;
    let Json(mut body) = body.map_err(|_| invalid())?;
    profile::request(&body).ok_or_else(invalid)?;
    let code = body["definition"]["code"]
        .as_str()
        .unwrap_or_default()
        .to_owned();
    let mut tx = state
        .pool
        .begin_with("BEGIN ISOLATION LEVEL REPEATABLE READ, READ ONLY")
        .await?;
    let saved = if code.is_empty() {
        None
    } else {
        let record = sharing_router::scoped_definition(&mut tx, &code, &actor, EDIT).await?;
        let (revision,archived,previous,sources):(i32,bool,String,Option<Value>)=sqlx::query_as(
            "SELECT d.revision,d.archived,d.bpmn_xml,r.bpmn_sources FROM public.process_definitions d
             LEFT JOIN public.process_definition_revisions r ON r.process_id=d.id AND r.revision=d.revision WHERE d.id=$1")
             .bind(record.id).fetch_one(&mut *tx).await?;
        if body["definition"]["revision"] != revision {
            return Err(ApiError::new(
                StatusCode::CONFLICT,
                "Process revision changed; reload before simulating",
            ));
        }
        if archived {
            return Err(ApiError::new(
                StatusCode::FORBIDDEN,
                "This process is archived",
            ));
        }
        definition_write::inherit_sources(&mut body, sources.as_ref())?;
        let mut model = tokio::task::spawn_blocking(move || validation::simulation(&previous))
            .await
            .map_err(|_| ApiError::internal())?
            .ok_or_else(invalid)?;
        Some(model["graph"].take())
    };
    let draft = profile::prepare(&mut body).await?;
    let roots: Vec<_> = std::iter::once(&draft).chain(saved.iter()).collect();
    let definitions = lab_simulation::current_call_graphs(&mut tx, &actor, &code, &roots).await?;
    tx.commit().await?;
    tokio::task::spawn_blocking(move || {
        Json(comparison(
            &code,
            &definitions,
            &draft,
            saved.as_ref(),
            &body,
        ))
    })
    .await
    .map_err(|_| ApiError::internal())
}

/// Lab cases created outside the editor carry typed envelopes. The editor
/// stores ordinary JSON and replay must apply the selected revision's types.
pub(crate) fn simulate(code: &str, definitions: &Definitions, case: &Value) -> Value {
    let context = &case["simulation_context"];
    let Some(graph) = definitions.get(code) else {
        return json!({"status":"error","error":"Process not found","steps":[],"output":null});
    };
    engine::run(
        code,
        definitions,
        graph,
        case,
        context,
        context["start_event_id"].as_str(),
        false,
    )
}

fn comparison(
    code: &str,
    definitions: &Definitions,
    draft: &Value,
    saved: Option<&Value>,
    case: &Value,
) -> Value {
    let entry = case["start_event_id"].as_str();
    let mut proposed = engine::run(code, definitions, draft, case, case, entry, true);
    let mut current = saved.map(|graph| {
        let old_entry = entry.filter(|id| {
            list(&graph["nodes"])
                .iter()
                .any(|n| n["kind"] == "start" && n["start_event"].is_null() && n["id"] == *id)
        });
        engine::run(code, definitions, graph, case, case, old_entry, true)
    });
    let difference = current
        .as_ref()
        .and_then(|saved| first_difference(saved, &proposed));
    for result in std::iter::once(&mut proposed).chain(current.iter_mut()) {
        for step in result["steps"].as_array_mut().into_iter().flatten() {
            if let Some(fields) = step.as_object_mut() {
                fields.remove("route");
                fields.remove("values");
            }
        }
        let exact = lab_simulation::exact_check(result, &case["expected"], &case["expected_error"]);
        if !exact.is_null() {
            result["exact_check"] = exact;
        }
    }
    json!({"draft":proposed,"saved":current,"difference":difference})
}

fn first_difference(saved: &Value, draft: &Value) -> Option<Value> {
    let left = list(&saved["steps"]);
    let right = list(&draft["steps"]);
    for (a, b) in left.iter().zip(right) {
        let kind = if a["node"] != b["node"]
            || a["kind"] != b["kind"]
            || (a["route"].is_object()
                && b["route"].is_object()
                && a["route"]["target"] != b["route"]["target"])
        {
            "path"
        } else if a["values"] != b["values"] {
            "values"
        } else {
            continue;
        };
        return Some(json!({"kind":kind,"saved":a,"draft":b}));
    }
    if left.len() != right.len() {
        let index = left.len().min(right.len());
        return Some(json!({"kind":"path","saved":left.get(index),"draft":right.get(index)}));
    }
    ["status", "error", "request"]
        .iter()
        .any(|&field| saved[field] != draft[field])
        .then(|| json!({"kind":"result","saved":left.last(),"draft":right.last()}))
}
