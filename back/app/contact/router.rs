//! Private Contact HTTP routes. CONTACT_ACCESS can read, CONTACT_EDIT can
//! also mutate. In both cases the active role's agent scope is rechecked.

use axum::{
    Json, Router,
    extract::{Path, Query, State, rejection::{JsonRejection, QueryRejection}},
    http::{HeaderMap, StatusCode},
    routing::{get, patch, post},
};
use serde::Deserialize;
use serde_json::{Value, json};
use sqlx::{Postgres, Transaction};
use uuid::Uuid;

use super::{coordinates, directory, edits, merge};
use crate::core::{
    authorize,
    http::{ApiError, AppState, localized},
    user::Actor,
};

const READ: &[&str] = &["CONTACT_ACCESS", "CONTACT_EDIT"];
const EDIT: &[&str] = &["CONTACT_EDIT"];
const GLOBAL: &str = "AGENT_MANAGE_ALL";

/// Shared with the pilot. Forgetting is composed separately with its storage roots.
pub(crate) fn routes() -> Router<AppState> {
    Router::new()
        .merge(super::books::routes())
        .merge(super::carddav::routes())
        .route("/api/contacts", get(list))
        .route("/api/contacts/defaults", get(defaults))
        .route("/api/contacts/discovery", get(discovery))
        .route("/api/contacts/{id}", get(detail))
        .route("/api/contacts", post(create))
        .route("/api/contacts/{id}", patch(update))
        .route("/api/contacts/{id}/merge", post(merge_contacts))
}

/// Isolated pilots may have no storage. Enforce both rights before reporting
/// the unavailable operation and never begin a partial retirement.
pub(crate) fn unconfigured_forget() -> Router<AppState> {
    Router::new().route("/api/contacts/{id}", axum::routing::delete(no_storage))
}

async fn no_storage(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path(raw): Path<String>,
) -> Result<StatusCode, ApiError> {
    parse_id(&raw)?;
    for privilege in [EDIT, &["MEMORY_EDIT"][..]] {
        authorize::require_any(&state.pool, &actor, &headers, privilege).await?;
    }
    Err(ApiError::new(StatusCode::SERVICE_UNAVAILABLE, "Contact storage is unavailable."))
}

#[derive(Clone, Copy)]
pub(super) enum Access {
    Read,
    Provision,
    Edit,
}

pub(super) async fn authorized(
    state: &AppState,
    actor: &Actor,
    headers: &HeaderMap,
    access: Access,
) -> Result<Transaction<'static, Postgres>, ApiError> {
    Ok(authorize_request(state, actor, headers, access, false).await?.0)
}

async fn authorize_request(
    state: &AppState,
    actor: &Actor,
    headers: &HeaderMap,
    access: Access,
    directory: bool,
) -> Result<(Transaction<'static, Postgres>, bool), ApiError> {
    let mut db = if matches!(access, Access::Read) {
        state.pool.begin_with("BEGIN ISOLATION LEVEL REPEATABLE READ").await?
    } else {
        state.pool.begin().await?
    };
    let required = if matches!(access, Access::Edit) { EDIT } else { READ };
    let mut codes = required.to_vec();
    if directory {
        codes.push(GLOBAL);
    }
    let grants = authorize::lock_granted_codes_in(&mut db, actor.user.id, actor.role_id, &codes).await?;
    if !required.iter().any(|code| grants.contains(*code)) {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            localized(
                headers,
                [
                    "Contact access denied.",
                    "Accès aux contacts refusé.",
                    "无权访问联系人。",
                ],
            ),
        ));
    }
    Ok((db, grants.contains(GLOBAL)))
}

async fn require_agent(
    db: &mut Transaction<'_, Postgres>,
    actor: &Actor,
    agent: i32,
    global: bool,
) -> Result<(), ApiError> {
    crate::app::agent::lock_managed(db, agent, actor.user.id, global)
        .await?
        .then_some(())
        .ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, "Agent not found"))
}

#[derive(Deserialize)]
struct PageQuery {
    agent_id: i32,
    #[serde(default)]
    q: String,
    #[serde(default = "default_limit")]
    limit: i64,
    #[serde(default)]
    offset: i64,
}

const fn default_limit() -> i64 {
    50
}

fn invalid_query() -> ApiError {
    ApiError::new(StatusCode::UNPROCESSABLE_ENTITY, "Invalid contact query.")
}

impl PageQuery {
    fn parse(query: Result<Query<Self>, QueryRejection>) -> Result<Self, ApiError> {
        let Query(query) = query.map_err(|_| invalid_query())?;
        if query.agent_id <= 0
            || !(1..=500).contains(&query.limit)
            || query.offset < 0
        {
            return Err(invalid_query());
        }
        Ok(query)
    }
}

async fn defaults(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
) -> Result<Json<Value>, ApiError> {
    let mut db = authorized(&state, &actor, &headers, Access::Read).await?;
    let country = coordinates::default_country(&mut db).await?;
    db.commit().await?;
    Ok(Json(json!({"country":country})))
}

async fn list(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    query: Result<Query<PageQuery>, QueryRejection>,
) -> Result<Json<directory::ContactPage>, ApiError> {
    let (mut db, global) = authorize_request(&state, &actor, &headers, Access::Read, true).await?;
    let query = PageQuery::parse(query)?;
    if query.q.chars().count() > 500 || query.q.contains('\0') {
        return Err(invalid_query());
    }
    require_agent(&mut db, &actor, query.agent_id, global).await?;
    let page =
        directory::list(&mut db, query.agent_id, &query.q, query.limit, query.offset).await?;
    db.commit().await?;
    Ok(Json(page))
}

async fn discovery(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    query: Result<Query<PageQuery>, QueryRejection>,
) -> Result<Json<Vec<directory::Discovery>>, ApiError> {
    let (mut db, global) = authorize_request(&state, &actor, &headers, Access::Read, true).await?;
    let query = PageQuery::parse(query)?;
    require_agent(&mut db, &actor, query.agent_id, global).await?;
    let rows = directory::discovery(&mut db, query.agent_id, query.limit, query.offset).await?;
    db.commit().await?;
    Ok(Json(rows))
}

pub(super) fn parse_id(raw: &str) -> Result<Uuid, ApiError> {
    Uuid::parse_str(raw).map_err(|_| {
        ApiError::path_validation("contact_item_id", "uuid_parsing", "Input should be a valid UUID")
    })
}

/// Keep validation errors structured without echoing parser diagnostics or
/// private contact fields. Transport and request size failures stay distinct.
fn input<T>(body: Result<Json<T>, JsonRejection>) -> Result<T, ApiError> {
    body.map(|Json(input)| input).map_err(|error| match error {
        JsonRejection::JsonSyntaxError(_) => {
            ApiError::invalid_body("json_invalid", "JSON decode error")
        }
        JsonRejection::MissingJsonContentType(_) => ApiError::invalid_body(
            "model_attributes_type",
            "Input should be a valid dictionary or object to extract fields from",
        ),
        JsonRejection::JsonDataError(_) => {
            ApiError::invalid_body("value_error", "Invalid contact data")
        }
        other => ApiError::new(other.status(), "Unable to read contact request."),
    })
}

async fn detail(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path(raw): Path<String>,
) -> Result<Json<directory::Contact>, ApiError> {
    let (mut db, global) = authorize_request(&state, &actor, &headers, Access::Read, true).await?;
    let id = parse_id(&raw)?;
    let agent = directory::owner(&mut db, id)
        .await?
        .ok_or_else(edits::missing)?;
    require_agent(&mut db, &actor, agent, global).await?;
    let contact = directory::get(&mut db, agent, id)
        .await?
        .ok_or_else(edits::missing)?;
    db.commit().await?;
    Ok(Json(contact))
}

async fn create(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    body: Result<Json<edits::Create>, JsonRejection>,
) -> Result<(StatusCode, Json<directory::Contact>), ApiError> {
    let (mut db, global) = authorize_request(&state, &actor, &headers, Access::Edit, true).await?;
    let input = input(body)?;
    if input.agent_id <= 0 {
        return Err(ApiError::body_validation("agent_id", "greater_than", "Input should be greater than 0"));
    }
    require_agent(&mut db, &actor, input.agent_id, global).await?;
    let contact = edits::create(&mut db, Some(actor.user.id), input).await?;
    crate::core::events::Fact::ContactCreated.commit(db).await?;
    Ok((StatusCode::CREATED, Json(contact)))
}

async fn update(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path(raw): Path<String>,
    body: Result<Json<edits::Update>, JsonRejection>,
) -> Result<Json<directory::Contact>, ApiError> {
    let (mut db, global) = authorize_request(&state, &actor, &headers, Access::Edit, true).await?;
    let input = input(body)?;
    let id = parse_id(&raw)?;
    let agent = directory::owner(&mut db, id)
        .await?
        .ok_or_else(edits::missing)?;
    require_agent(&mut db, &actor, agent, global).await?;
    let contact = edits::update(&mut db, Some(actor.user.id), agent, id, input).await?;
    crate::core::events::Fact::ContactUpdated.commit(db).await?;
    Ok(Json(contact))
}

#[cfg(test)]
mod tests;

async fn merge_contacts(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path(raw): Path<String>,
    body: Result<Json<merge::Merge>, JsonRejection>,
) -> Result<Json<merge::MergeResult>, ApiError> {
    let (mut db, global) = authorize_request(&state, &actor, &headers, Access::Edit, true).await?;
    let input = input(body)?;
    let id = Uuid::parse_str(&raw).map_err(|_| {
        ApiError::path_validation("source_contact_item_id", "uuid_parsing", "Input should be a valid UUID")
    })?;
    let agent = directory::owner(&mut db, id)
        .await?
        .ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, "Source contact not found."))?;
    require_agent(&mut db, &actor, agent, global).await?;
    let result = edits::merge(&mut db, Some(actor.user.id), agent, id, input.target_contact_item_id).await?;
    db.commit().await?;
    Ok(Json(result))
}
