//! Private Contact HTTP routes. CONTACT_ACCESS can read, CONTACT_EDIT can
//! also mutate. In both cases the active role's agent scope is rechecked.

use axum::{
    Json, Router,
    extract::{Path, Query, State, rejection::QueryRejection},
    http::{HeaderMap, StatusCode},
    routing::get,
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
const GLOBAL: &[&str] = &["AGENT_MANAGE_ALL"];

pub(crate) fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/contacts", get(list).post(create))
        .route("/api/contacts/defaults", get(defaults))
        .route("/api/contacts/discovery", get(discovery))
        .route("/api/contacts/{id}", get(detail).patch(update))
        .route(
            "/api/contacts/{id}/merge",
            axum::routing::post(merge_contacts),
        )
}

async fn authorized(
    state: &AppState,
    actor: &Actor,
    headers: &HeaderMap,
    writable: bool,
) -> Result<Transaction<'static, Postgres>, ApiError> {
    let mut db = state.pool.begin().await?;
    if !writable {
        sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ")
            .execute(&mut *db)
            .await?;
    }
    let privileges = if writable { EDIT } else { READ };
    if !authorize::lock_any(&mut db, actor.user.id, actor.role_id, privileges).await? {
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
    Ok(db)
}

async fn require_agent(
    db: &mut Transaction<'_, Postgres>,
    actor: &Actor,
    agent: i32,
) -> Result<(), ApiError> {
    let global = authorize::lock_any(db, actor.user.id, actor.role_id, GLOBAL).await?;
    let found = sqlx::query_scalar::<_, i32>(
        "SELECT id FROM public.agents WHERE id=$1 AND deleted_at IS NULL AND (user_id=$2 OR $3) FOR SHARE",
    ).bind(agent).bind(actor.user.id).bind(global).fetch_optional(&mut **db).await?;
    found
        .map(|_| ())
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
            || query.q.chars().count() > 500
            || query.q.contains('\0')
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
    let mut db = authorized(&state, &actor, &headers, false).await?;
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
    let mut db = authorized(&state, &actor, &headers, false).await?;
    let query = PageQuery::parse(query)?;
    require_agent(&mut db, &actor, query.agent_id).await?;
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
    let mut db = authorized(&state, &actor, &headers, false).await?;
    let query = PageQuery::parse(query)?;
    require_agent(&mut db, &actor, query.agent_id).await?;
    let rows = directory::discovery(&mut db, query.agent_id, query.limit, query.offset).await?;
    db.commit().await?;
    Ok(Json(rows))
}

pub(super) fn parse_id(raw: &str) -> Result<Uuid, ApiError> {
    Uuid::parse_str(raw).map_err(|_| {
        ApiError::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            "Invalid contact identifier.",
        )
    })
}

async fn detail(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path(raw): Path<String>,
) -> Result<Json<directory::Contact>, ApiError> {
    let mut db = authorized(&state, &actor, &headers, false).await?;
    let id = parse_id(&raw)?;
    let agent = directory::owner(&mut db, id)
        .await?
        .ok_or_else(edits::missing)?;
    require_agent(&mut db, &actor, agent).await?;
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
    Json(input): Json<edits::Create>,
) -> Result<(StatusCode, Json<directory::Contact>), ApiError> {
    let mut db = authorized(&state, &actor, &headers, true).await?;
    if input.agent_id <= 0 {
        return Err(invalid_query());
    }
    require_agent(&mut db, &actor, input.agent_id).await?;
    let contact = edits::create(&mut db, input).await?;
    db.commit().await?;
    Ok((StatusCode::CREATED, Json(contact)))
}

async fn update(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path(raw): Path<String>,
    Json(input): Json<edits::Update>,
) -> Result<Json<directory::Contact>, ApiError> {
    let mut db = authorized(&state, &actor, &headers, true).await?;
    let id = parse_id(&raw)?;
    let agent = directory::owner(&mut db, id)
        .await?
        .ok_or_else(edits::missing)?;
    require_agent(&mut db, &actor, agent).await?;
    let contact = edits::update(&mut db, agent, id, input).await?;
    db.commit().await?;
    Ok(Json(contact))
}

#[cfg(test)]
mod tests;

async fn merge_contacts(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path(raw): Path<String>,
    Json(input): Json<merge::Merge>,
) -> Result<Json<merge::MergeResult>, ApiError> {
    let mut db = authorized(&state, &actor, &headers, true).await?;
    let id = parse_id(&raw)?;
    let agent = directory::owner(&mut db, id)
        .await?
        .ok_or_else(edits::missing)?;
    require_agent(&mut db, &actor, agent).await?;
    let result = edits::merge(&mut db, agent, id, input.target_contact_item_id).await?;
    db.commit().await?;
    Ok(Json(result))
}
