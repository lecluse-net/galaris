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
    definition_archive::{self, WRITE, impact},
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
    actor.lock_grant(&mut tx, &headers, WRITE).await?;
    let user = actor.user.id;
    let global = authorize::lock_any(&mut tx, user, actor.role_id, &["AGENT_MANAGE_ALL"]).await?;
    let admin = authorize::lock_any(&mut tx, user, actor.role_id, &["PROCESS_ADMIN"]).await?;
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
    let (agent, owner) =
        owner_principal(&mut tx, meta.owner, principal, user, global, admin).await?;
    let (xml, sources, _) = definition_validation::prepare(&code, &body).await?;
    let service: i32 =
        sqlx::query_scalar("SELECT id FROM public.services WHERE code='galaris' FOR SHARE")
            .fetch_optional(&mut *tx)
            .await?
            .ok_or_else(|| {
                ApiError::new(
                    StatusCode::UNPROCESSABLE_ENTITY,
                    "The Galaris system Tool is unavailable",
                )
            })?;
    let id: i32 = sqlx::query_scalar(
        "WITH config AS (
             INSERT INTO public.share_configs(id,resource_kind)
             VALUES(gen_random_uuid(),'process') RETURNING id
         )
         INSERT INTO public.process_definitions(
            agent_id,owner_user_id,service_id,engine_process_id,code,label,description,
            bpmn_xml,share_id,share_kind,created_by)
         SELECT $1,$2,$3,$4,$4,$5,$6,$7,config.id,'process',$8 FROM config
         ON CONFLICT DO NOTHING RETURNING id",
    )
    .bind(agent)
    .bind(owner)
    .bind(service)
    .bind(&code)
    .bind(title)
    .bind(meta.description)
    .bind(&xml)
    .bind(user)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or_else(|| {
        ApiError::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            "This process code has already been used",
        )
    })?;
    sqlx::query(
        "INSERT INTO public.process_definition_revisions(
        id,process_id,revision,bpmn_xml,bpmn_sources,author_agent_id)
        VALUES(gen_random_uuid(),$1,1,$2,$3,$4)",
    )
    .bind(id)
    .bind(xml)
    .bind(sources)
    .bind(agent)
    .execute(&mut *tx)
    .await?;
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
    let row = definition_archive::lock(&mut tx, &code, &actor, &headers).await?;
    if row.revision != meta.expected_revision {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            "Process revision changed; reload before saving",
        ));
    }
    let previous: Option<Value> = sqlx::query_scalar::<_, Option<Value>>(
        "SELECT nullif(bpmn_sources,'null'::jsonb) FROM public.process_definition_revisions
         WHERE process_id=$1 AND revision=$2",
    )
    .bind(row.id)
    .bind(row.revision)
    .fetch_optional(&mut *tx)
    .await?
    .flatten();
    inherit_sources(&mut body, previous.as_ref())?;
    // Imported models may be renamed without replacing their immutable source
    // files. Never permit a graph conversion or an explicit empty bundle to
    // silently discard dependencies outside the standalone compiler.
    let revised = if let Some(bundle) = previous
        .as_ref()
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
        definition_archive::store_revision(
            &mut tx,
            row.id,
            actor.user.id,
            &row.bpmn_xml,
            Some(bundle),
        )
        .await?
    } else {
        let namespace = if body["graph"].is_null() {
            None
        } else {
            Some(previous_namespace(&row.bpmn_xml)?)
        };
        let (xml, mut sources, model) =
            definition_validation::prepare_in_namespace(&code, &body, namespace.as_deref()).await?;
        if namespace.is_some() {
            sources = previous.clone();
        }
        if row.bpmn_xml != xml || sources != previous {
            let digest = impact::update_digest(&xml, sources.as_ref());
            if let Some(reply) =
                impact::check(&mut tx, &actor, &row, &code, Some((digest, &model)), review).await?
            {
                return Ok(reply);
            }
        }
        definition_archive::store_revision(&mut tx, row.id, actor.user.id, &xml, sources.as_ref())
            .await?
    };
    let mut facts = Vec::new();
    if revised {
        facts.push(Fact::ProcessDefinitionRevised);
    }
    if title.is_some() || meta.description.is_some() {
        let update = sqlx::query("UPDATE public.process_definitions
            SET label=coalesce($2,label),description=coalesce($3,description)
            WHERE id=$1 AND (label IS DISTINCT FROM coalesce($2,label)
                OR description IS DISTINCT FROM coalesce($3,description))")
            .bind(row.id).bind(title).bind(meta.description).execute(&mut *tx).await?;
        if update.rows_affected() == 1 {
            facts.push(Fact::ProcessDefinitionUpdated);
        }
    }
    Ok(definition_detail::finish_response(tx, row.id, &actor, true, facts)
        .await?
        .into_response())
}

#[cfg(test)]
mod tests;
#[cfg(test)]
pub(super) use tests::verify;
