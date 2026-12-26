//! Human Process authoring. XML and its source bundle form a single revision.
use axum::{
    Json, Router,
    extract::{Path, State, rejection::JsonRejection},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    routing::{post, put},
};
use serde::Deserialize;
use serde_json::{Value, json};
use uuid::Uuid;

use super::{
    bpmn_linear_compiler::validation::authoring,
    definition_archive::{self, impact},
    definition_store::{Current, New, Save, WRITE},
    definition_detail,
    definition_owner::{Kind, manages_agent, owner_principal},
    definition_validation,
};
use crate::core::{
    authorize,
    events::Fact,
    http::{ApiError, AppState},
    user::Actor,
};

pub(super) fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/processes/internal/definitions", post(create))
        .route("/api/processes/internal/definitions/{code}", put(update))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Create {
    title: String,
    description: Option<String>,
    agent_id: i32,
    #[serde(default)]
    owner: Kind,
    owner_id: Option<i32>,
    code: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Update {
    expected_revision: i32,
    title: Option<String>,
    description: Option<String>,
    confirm_call_impact: Option<String>,
}

fn invalid() -> ApiError {
    ApiError::new(
        StatusCode::UNPROCESSABLE_ENTITY,
        "Invalid Process definition",
    )
}

fn request<T: serde::de::DeserializeOwned>(
    input: Result<Json<Value>, JsonRejection>,
) -> Result<(T, Value), ApiError> {
    let Json(Value::Object(mut fields)) = input.map_err(|_| invalid())? else {
        return Err(invalid());
    };
    let mut body = json!({});
    for key in ["xml", "graph", "process_ref", "imports", "location"] {
        if let Some(value) = fields.remove(key) {
            body[key] = value;
        }
    }
    let metadata = serde_json::from_value(Value::Object(fields)).map_err(|_| invalid())?;
    Ok((metadata, body))
}

fn title(raw: &str) -> Result<&str, ApiError> {
    if raw.chars().count() > 255 || raw.trim().is_empty() || raw.contains('\0') {
        return Err(ApiError::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            "A Process title must contain 1 to 255 characters",
        ));
    }
    Ok(raw.trim())
}

async fn create(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    input: Result<Json<Value>, JsonRejection>,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    authorize::require_any(&state.pool, &actor, &headers, WRITE).await?;
    let (meta, body) = request::<Create>(input)?;
    let title = title(&meta.title)?;
    if meta.agent_id <= 0
        || meta.owner_id.is_some_and(|id| id <= 0)
        || meta.description.as_ref().is_some_and(|s| s.contains('\0'))
    {
        return Err(invalid());
    }
    let code = meta
        .code
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| format!("proc_{}", Uuid::new_v4().simple()));
    if !authoring::valid_code(&code) {
        return Err(ApiError::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            "Invalid immutable process code",
        ));
    }

    let mut tx = state.pool.begin().await?;
    let user = actor.user.id;
    let (global, admin) = super::run_access::Grants::pin(&mut tx, &actor, &headers, WRITE)
        .await?
        .management();
    if !manages_agent(&mut tx, meta.agent_id, user, global).await? {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "Agent outside the current management scope",
        ));
    }
    let principal = meta.owner_id.unwrap_or(match meta.owner {
        Kind::Agent => meta.agent_id,
        Kind::User => user,
    });
    let (agent, owner) = if matches!(meta.owner, Kind::Agent) && principal == meta.agent_id {
        // Already locked and authorized as the launch principal.
        (Some(principal), None)
    } else {
        owner_principal(&mut tx, meta.owner, principal, user, global, admin).await?
    };
    let (xml, sources, model) = definition_validation::prepare(&code, &body).await?;
    definition_validation::check_calls(&mut tx, &actor, &code, &model).await?;
    let service: i32 = crate::app::services::management_read::lock_by_code(&mut tx, "galaris")
        .await?
        .ok_or_else(|| {
            ApiError::new(
                StatusCode::UNPROCESSABLE_ENTITY,
                "The Galaris system Tool is unavailable",
            )
        })?;
    let id = New {
        agent,
        owner,
        service,
        code: &code,
        title,
        description: meta.description.as_deref(),
        xml: &xml,
        sources: sources.as_ref(),
    }
    .insert(&mut tx, user)
    .await?
    .ok_or_else(|| {
        ApiError::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            "This process code has already been used",
        )
    })?;
    Ok((
        StatusCode::CREATED,
        definition_detail::finish_response(tx, id, &actor, true, vec![Fact::ProcessDefinitionCreated])
            .await?,
    ))
}

// Rebuilding a graph cannot drop elements outside the closed authoring profile.
pub(super) fn previous_namespace(xml: &str) -> Result<String, ApiError> {
    definition_validation::model(xml)
        .and_then(|model| model["target_namespace"].as_str().map(str::to_owned))
        .ok_or_else(|| {
            ApiError::new(
                StatusCode::UNPROCESSABLE_ENTITY,
                "This document requires an XML edit",
            )
        })
}

pub(super) fn inherit_sources(body: &mut Value, previous: Option<&Value>) -> Result<(), ApiError> {
    if !body["location"].is_null() && body["imports"].is_null() {
        return Err(invalid());
    }
    let Some(sources) = previous.filter(|v| !v.is_null()) else {
        return Ok(());
    };
    let imports = sources["imports"].as_object().ok_or_else(invalid)?;
    if !body["graph"].is_null() {
        if !imports.is_empty() || !body["imports"].is_null() {
            return Err(invalid());
        }
        return Ok(());
    }
    for key in ["imports", "location"] {
        if body[key].is_null() {
            body[key] = sources[key].clone();
        }
    }
    Ok(())
}

async fn update(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path(code): Path<String>,
    input: Result<Json<Value>, JsonRejection>,
) -> Result<Response, ApiError> {
    authorize::require_any(&state.pool, &actor, &headers, WRITE).await?;
    let (meta, mut body) = request::<Update>(input)?;
    let title = meta.title.as_deref().map(title).transpose()?;
    let review = definition_archive::review(meta.confirm_call_impact.as_deref())?;
    if meta.expected_revision < 1
        || meta.description.as_ref().is_some_and(|s| s.contains('\0'))
        || body["xml"].is_null() == body["graph"].is_null()
    {
        return Err(invalid());
    }
    let mut tx = state.pool.begin().await?;
    let row = Current::lock(&mut tx, &code, &actor, &headers, true).await?;
    row.expect_revision(meta.expected_revision)?;
    let previous = row.sources.as_ref();
    if !body["graph"].is_null()
        && let Some(xml) = super::signal_deliveries::profile::edit(&row.bpmn_xml, &body["graph"])
    {
        body["xml"] = json!(xml);
        body["graph"] = Value::Null;
    }
    inherit_sources(&mut body, previous)?;
    // Imported models may be renamed without replacing their immutable source
    // files. Never permit a graph conversion or an explicit empty bundle to
    // silently discard dependencies outside the standalone compiler.
    let (xml, sources) = if let Some(bundle) = previous
        .filter(|v| v["imports"].as_object().is_some_and(|m| !m.is_empty()))
    {
        if body["xml"] != row.bpmn_xml
            || !body["process_ref"].is_null()
            || body["imports"] != bundle["imports"]
            || body["location"] != bundle["location"]
        {
            return Err(ApiError::new(
                StatusCode::UNPROCESSABLE_ENTITY,
                "Cannot replace an imported Process in the standalone editor",
            ));
        }
        (row.bpmn_xml, row.sources)
    } else {
        let namespace = if body["graph"].is_null() {
            None
        } else {
            Some(previous_namespace(&row.bpmn_xml)?)
        };
        let (xml, mut sources, model) =
            definition_validation::prepare_in_namespace(&code, &body, namespace.as_deref()).await?;
        definition_validation::check_calls(&mut tx, &actor, &code, &model).await?;
        if namespace.is_some() {
            sources = row.sources.clone();
        }
        if row.bpmn_xml != xml || sources.as_ref() != previous {
            let digest = impact::update_digest(&xml, sources.as_ref());
            if let Some(reply) =
                impact::check(&mut tx, &actor, &row, &code, Some((digest, &model)), review).await?
            {
                return Ok(reply);
            }
        }
        (xml, sources)
    };
    let changes = Save {
        id: row.id,
        expected: meta.expected_revision,
        xml: &xml,
        sources: sources.as_ref(),
        author: None,
        title,
        description: meta.description.as_deref(),
    }
    .apply(&mut tx, actor.user.id)
    .await?;
    let mut facts = Vec::new();
    if changes.revised {
        facts.push(Fact::ProcessDefinitionRevised);
    }
    if changes.renamed {
        facts.push(Fact::ProcessDefinitionUpdated);
    }
    Ok(definition_detail::finish_response(tx, row.id, &actor, true, facts)
        .await?
        .into_response())
}

#[cfg(test)]
mod tests;
#[cfg(test)]
pub(super) use tests::verify;
