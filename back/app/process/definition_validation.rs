//! Validate a draft against the closed Process authoring profile without
//! persisting it. The same schema and compiler guard create and update.
use super::{
    bpmn_linear_compiler::validation::{self, authoring},
    collaborations, definition_store, definition_write,
};
use crate::core::{
    authorize,
    http::{ApiError, AppState},
    user::Actor,
};
use axum::{
    Json, Router,
    extract::{State, rejection::JsonRejection},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    routing::post,
};
use serde_json::{Value, json};

mod calls;
mod diagnostics;
pub(super) use calls::has_calls;
#[cfg(test)]
pub(super) mod tests;

pub(super) fn routes() -> Router<AppState> {
    Router::new().route("/api/processes/internal/validate", post(validate))
}

const PROVIDE: &str = "Provide either a process diagram or process XML";
const SELECTION: &str = "Selecting a process requires XML";
const PROFILE: &str = "The process diagram is invalid or contains unsupported activities";
const SCHEMA: &str = "The XML does not match the process schema";
type Prepared = (String, Option<Value>, Value);

pub(super) async fn check_calls(
    db: &mut sqlx::PgConnection,
    actor: &Actor,
    code: &str,
    model: &Value,
) -> Result<(), ApiError> {
    if let Some(issue) = calls::check(db, actor, code, &model["graph"], true).await? {
        return Err(ApiError::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            issue["message"].as_str().unwrap_or(PROFILE),
        ));
    }
    Ok(())
}

fn invalid(message: &'static str) -> ApiError {
    ApiError::new(StatusCode::UNPROCESSABLE_ENTITY, message)
}
fn rejected(message: &'static str) -> Response {
    (
        StatusCode::UNPROCESSABLE_ENTITY,
        Json(json!({"valid":false,"detail":message,
        "diagnostics":[{"code":"invalid_graph","severity":"error","message":message}]})),
    )
        .into_response()
}

fn validate_shape(body: &Value) -> Result<(), ApiError> {
    if body["graph"].is_null() == body["xml"].is_null() {
        return Err(invalid(PROVIDE));
    }
    if body["graph"].is_null() {
        if !body["xml"].as_str().is_some_and(|s| s.len() <= 2_000_000) {
            return Err(invalid(PROFILE));
        }
    } else if !body["process_ref"].is_null() {
        return Err(invalid(SELECTION));
    }
    for key in ["process_ref", "location"] {
        if !body[key].is_null()
            && !body[key]
                .as_str()
                .is_some_and(|s| (1..=2048).contains(&s.chars().count()))
        {
            return Err(invalid(PROFILE));
        }
    }
    if (!body["imports"].is_null()
        && (!body["graph"].is_null()
            || !body["imports"]
                .as_object()
                .is_some_and(|map| map.is_empty())))
        || (!body["location"].is_null() && body["imports"].is_null())
    {
        return Err(invalid("Only standalone process documents are supported"));
    }
    Ok(())
}

pub(super) async fn prepare(code: &str, body: &Value) -> Result<Prepared, ApiError> {
    prepare_in_namespace(code, body, None).await
}

pub(super) async fn prepare_in_namespace(
    code: &str,
    body: &Value,
    namespace: Option<&str>,
) -> Result<Prepared, ApiError> {
    checked(code, body, namespace).await.map_err(|e| e.0)
}

pub(super) fn model(xml: &str) -> Option<Value> {
    if let Some(model) = super::signal_deliveries::profile::model(xml) { return Some(model); }
    let mut model = super::definition_detail::compiled(xml)?;
    if super::bpmn_linear_compiler::timer_cycle::parse(&model["graph"]).is_some() {
        model["xml"] = json!(xml);
        return Some(model);
    }
    if model["declared_executable"] == false
        || !model["graph"]["execution_agent_id"].is_null()
        || !model["target_namespace"]
            .as_str()
            .is_some_and(|s| !s.is_empty())
        || model["graph"]["nodes"].as_array()?.iter().any(|node| {
            !matches!(
                node["kind"].as_str(),
                Some(
                    "start"
                        | "end"
                        | "subprocess"
                        | "error_boundary"
                        | "event_none"
                        | "task"
                        | "human_task"
                        | "call"
                        | "event_wait"
                        | "timer"
                        | "tool_call"
                        | "rest"
                        | "python"
                        | "code"
                        | "parallel"
                        | "if"
                        | "for"
                        | "while"
                        | "foreach"
                )
            )
        })
    {
        return None;
    }
    model["xml"] = json!(xml);
    Some(model)
}

// Preserve infrastructure failures (e.g. unavailable schema validator)
// separately from a user-correctable draft diagnostic.
async fn checked(
    code: &str,
    body: &Value,
    namespace: Option<&str>,
) -> Result<Prepared, (ApiError, &'static str)> {
    validate_shape(body).map_err(|e| (e, PROFILE))?;
    let sources = (!body["imports"].is_null()).then(
        || json!({"imports":{},"location":body["location"].as_str().unwrap_or("process.bpmn")}),
    );
    let xml = if let Some(xml) = body["xml"].as_str() {
        xml.to_owned()
    } else {
        let code = code.to_owned();
        let data = json!({"graph":body["graph"]});
        let ns = namespace.map(str::to_owned);
        tokio::task::spawn_blocking(move || {
            authoring::prepare_in_namespace(&code, &data, ns.as_deref())
        })
        .await
        .map_err(|_| (ApiError::internal(), PROFILE))?
        .ok_or_else(|| (invalid(PROFILE), PROFILE))?
    };
    collaborations::validate_xml(&xml, sources.as_ref())
        .await
        .map_err(|e| (e, SCHEMA))?;
    let selection = body["process_ref"].clone();
    let (xml, model) = tokio::task::spawn_blocking(move || {
        if !selection.is_null() {
            validation::validate(&json!({"xml":xml,"process_ref":selection}))?;
        }
        let model = model(&xml)?;
        Some((xml, model))
    })
    .await
    .map_err(|_| (ApiError::internal(), PROFILE))?
    .ok_or_else(|| (invalid(PROFILE), PROFILE))?;
    Ok((xml, sources, model))
}

async fn validate(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    body: Result<Json<Value>, JsonRejection>,
) -> Result<Response, ApiError> {
    authorize::require_any(
        &state.pool,
        &actor,
        &headers,
        &["PROCESS_READ", "PROCESS_EDIT", "PROCESS_ADMIN"],
    )
    .await?;
    let Json(mut body) = body.map_err(|_| invalid(PROFILE))?;
    if body.as_object().is_none_or(|fields| {
        fields.keys().any(|k| {
            !matches!(
                k.as_str(),
                "graph" | "xml" | "process_ref" | "imports" | "location" | "definition"
            )
        })
    }) {
        return Err(invalid(PROFILE));
    }
    if body["graph"].is_null() == body["xml"].is_null() {
        return Ok(rejected(PROVIDE));
    }
    if !body["graph"].is_null() && !body["process_ref"].is_null() {
        return Ok(rejected(SELECTION));
    }
    if validate_shape(&body).is_err() {
        return Ok(rejected(PROFILE));
    }
    let mut code = String::from("workflow");
    let mut namespace = None;
    if !body["definition"].is_null() {
        let context = &body["definition"];
        let Some((name, expected)) = context["code"].as_str().zip(context["revision"].as_i64())
        else {
            return Err(invalid(PROFILE));
        };
        if expected < 1
            || !(1..=255).contains(&name.chars().count())
            || context.as_object().is_none_or(|m| m.len() != 2)
        {
            return Err(invalid(PROFILE));
        }
        code = name.to_owned();
        let (mut tx, scope) = definition_store::snapshot(&state, &actor, &headers).await?;
        let current = definition_store::Current::read(&mut tx, &code, &actor, scope, true).await?;
        tx.commit().await?;
        if i64::from(current.revision) != expected {
            return Err(ApiError::new(
                StatusCode::CONFLICT,
                "Process revision changed; reload before validating",
            ));
        }
        if definition_write::inherit_sources(&mut body, current.sources.as_ref()).is_err() {
            return Ok(rejected(PROFILE));
        }
        if !body["graph"].is_null() {
            let Ok(saved) = definition_write::previous_namespace(&current.bpmn_xml) else {
                return Ok(rejected(PROFILE));
            };
            namespace = Some(saved);
        }
    }
    let (xml, _, mut model) = match checked(&code, &body, namespace.as_deref()).await {
        Ok(value) => value,
        Err((e, label)) if e.status() == StatusCode::UNPROCESSABLE_ENTITY => {
            return Ok(rejected(label));
        }
        Err((e, _)) => return Err(e),
    };
    let graph = model["graph"].take();
    if has_calls(&graph) {
        let (mut tx, _) = definition_store::snapshot(&state, &actor, &headers).await?;
        // A new draft has no immutable code yet. "workflow" is only its
        // temporary XML identifier and may also name a real target.
        let caller = if body["definition"].is_null() {
            ""
        } else {
            &code
        };
        let issue = calls::check(&mut tx, &actor, caller, &graph, false).await?;
        tx.commit().await?;
        if let Some(issue) = issue {
            return Ok((
                StatusCode::UNPROCESSABLE_ENTITY,
                Json(json!({"valid":false,"detail":issue["message"],"diagnostics":[issue]})),
            )
                .into_response());
        }
    }
    let Some(warnings) = diagnostics::missing(&graph) else {
        return Ok(rejected("Too many variable diagnostics"));
    };
    Ok(Json(json!({"valid":true,"graph":graph,"xml":xml,"diagnostics":warnings})).into_response())
}
