//! Calendar management routes use the human's selected role and agent ownership.

#[cfg(test)]
mod tests;

use axum::{
    Json, Router,
    extract::{Path, Query, State},
    http::{HeaderMap, StatusCode},
    routing::{get, post},
};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sqlx::{FromRow, Postgres, Transaction};

use super::{dispatch, event_commands, event_read, execution_read, feed_commands, feeds, journal};
use crate::core::{
    authorize,
    http::{ApiError, AppState},
    user::Actor,
};

const READ: &[&str] = &["CALENDAR_ACCESS", "CALENDAR_EDIT"];
const GLOBAL: &[&str] = &["AGENT_MANAGE_ALL"];

pub(super) fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/calendars/personal", get(personal))
        .route("/api/calendars", get(list).post(feed_commands::create))
        .route(
            "/api/calendars/{id}",
            get(detail)
                .put(feed_commands::update)
                .delete(feed_commands::delete),
        )
        .route("/api/calendars/{id}/test", post(feed_commands::test))
        .route("/api/calendars/connection-options", get(connection_options))
        .route("/api/calendars/resources", get(resources))
        .route("/api/calendars/reminders", get(execution_read::reminders))
        .route(
            "/api/calendars/{id}/executions/{trigger}/relaunch",
            post(dispatch::relaunch),
        )
        .route("/api/calendars/events", get(event_read::list))
        .route(
            "/api/calendars/execution-states",
            post(execution_read::execution_states),
        )
        .route("/api/calendars/{id}/sync-runs", get(journal::sync_runs))
        .route("/api/calendars/{id}/conflicts", get(journal::conflicts))
        .route(
            "/api/calendars/{id}/process-options",
            get(event_commands::process_options),
        )
        .route("/api/calendars/{id}/events", post(event_commands::create))
        .route(
            "/api/calendars/{id}/events/{event}",
            get(event_read::detail)
                .put(event_commands::update)
                .delete(event_commands::delete),
        )
        .route(
            "/api/calendars/{id}/events/{event}/resolve",
            post(event_commands::resolve),
        )
        .route(
            "/api/calendars/{id}/events/{event}/history",
            get(journal::history),
        )
        .route(
            "/api/calendars/{id}/events/{event}/actions",
            get(journal::actions).post(event_commands::add_action),
        )
        .route(
            "/api/calendars/{id}/events/{event}/actions/{action}",
            axum::routing::put(event_commands::update_action),
        )
}

pub(super) fn missing(message: &'static str) -> ApiError {
    ApiError::new(StatusCode::NOT_FOUND, message)
}

pub(super) fn invalid(message: &'static str) -> ApiError {
    ApiError::new(StatusCode::UNPROCESSABLE_ENTITY, message)
}

pub(super) async fn begin<'a>(
    state: &'a AppState,
    actor: &Actor,
    headers: &HeaderMap,
    provision: bool,
) -> Result<(Transaction<'a, Postgres>, bool), ApiError> {
    authorize::require_any(&state.pool, actor, headers, READ).await?;
    let mut tx = state.pool.begin().await?;
    let global = if provision {
        // This read can provision the caller's automatic calendar, so keep
        // authorization valid through its commit.
        if !authorize::lock_any(&mut tx, actor.user.id, actor.role_id, READ).await? {
            return Err(ApiError::new(StatusCode::FORBIDDEN, "Missing privilege"));
        }
        authorize::lock_any(&mut tx, actor.user.id, actor.role_id, GLOBAL).await?
    } else {
        sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ READ ONLY")
            .execute(&mut *tx)
            .await?;
        let allowed = authorize::check_any_in(&mut *tx, actor, READ).await?;
        if !allowed {
            return Err(ApiError::new(StatusCode::FORBIDDEN, "Missing privilege"));
        }
        authorize::check_any_in(&mut *tx, actor, GLOBAL).await?
    };
    Ok((tx, global))
}

pub(super) async fn begin_edit<'a>(
    state: &'a AppState,
    actor: &Actor,
    headers: &HeaderMap,
) -> Result<(Transaction<'a, Postgres>, bool), ApiError> {
    authorize::require_any(&state.pool, actor, headers, &["CALENDAR_EDIT"]).await?;
    let mut tx = state.pool.begin().await?;
    if !authorize::lock_any(&mut tx, actor.user.id, actor.role_id, &["CALENDAR_EDIT"]).await? {
        return Err(ApiError::new(StatusCode::FORBIDDEN, "Missing privilege"));
    }
    let global = authorize::lock_any(&mut tx, actor.user.id, actor.role_id, GLOBAL).await?;
    Ok((tx, global))
}

#[derive(Deserialize)]
struct Filter {
    connection_id: Option<i32>,
    agent_id: Option<i32>,
}

async fn list(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Query(filter): Query<Filter>,
) -> Result<Json<Vec<feeds::View>>, ApiError> {
    if [filter.connection_id, filter.agent_id]
        .into_iter()
        .flatten()
        .any(|id| id <= 0)
    {
        return Err(invalid("Invalid Calendar filter"));
    }
    let (mut tx, global) = begin(&state, &actor, &headers, filter.connection_id.is_some()).await?;
    if let Some(id) = filter.connection_id {
        let account = feeds::lock_account(&mut tx, id, actor.user.id, global)
            .await?
            .ok_or_else(|| missing("Calendar connection not found"))?;
        feeds::ensure(&mut tx, id, &account, state.encryption.as_deref()).await?;
    } else {
        let agent = filter.agent_id.ok_or_else(|| missing("Agent not found"))?;
        let allowed: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT FROM public.agents
                WHERE id=$1 AND deleted_at IS NULL AND (user_id=$2 OR $3))",
        )
        .bind(agent)
        .bind(actor.user.id)
        .bind(global)
        .fetch_one(&mut *tx)
        .await?;
        if !allowed {
            return Err(missing("Agent not found"));
        }
    }
    let views = feeds::list(
        &mut tx,
        actor.user.id,
        global,
        filter.connection_id,
        filter.agent_id,
        None,
    )
    .await?
    .into_iter()
    .map(|feed| feed.project(state.encryption.as_deref(), true))
    .collect::<Result<Vec<_>, _>>()?;
    tx.commit().await?;
    Ok(Json(views))
}

async fn detail(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path(id): Path<i32>,
) -> Result<Json<feeds::View>, ApiError> {
    let (mut tx, global) = begin(&state, &actor, &headers, false).await?;
    let feed = feeds::list(&mut tx, actor.user.id, global, None, None, Some(id))
        .await?
        .pop()
        .ok_or_else(|| missing("Calendar not found"))?;
    let view = feed.project(state.encryption.as_deref(), false)?;
    tx.commit().await?;
    Ok(Json(view))
}

#[derive(Serialize, FromRow)]
struct ConnectionOption {
    id: i32,
    agent_id: i32,
    label: String,
}

async fn connection_options(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
) -> Result<Json<Vec<ConnectionOption>>, ApiError> {
    let (mut tx, global) = begin(&state, &actor, &headers, false).await?;
    let options = sqlx::query_as(
        "WITH accounts AS (
            SELECT c.id, c.agent_id, a.first_name || ' ' || a.last_name AS agent_name,
                   s.code, s.label, s.calendar_config
            FROM public.connections c JOIN public.agents a ON a.id=c.agent_id AND a.deleted_at IS NULL
            JOIN public.services s ON s.id=c.service_id WHERE a.user_id=$1 OR $2
         ), options AS (
             SELECT id, agent_id, agent_name AS label, 0 AS kind FROM accounts WHERE code='calendar'
             UNION ALL
             SELECT id, agent_id, agent_name || ' · ' || label, 1 FROM accounts
                WHERE calendar_config IS NOT NULL AND calendar_config <> 'null'::jsonb
         ) SELECT id, agent_id, label FROM options ORDER BY kind, id",
    ).bind(actor.user.id).bind(global).fetch_all(&mut *tx).await?;
    tx.commit().await?;
    Ok(Json(options))
}

#[derive(Deserialize)]
struct Search {
    #[serde(default)]
    query: String,
    #[serde(default)]
    skip: i64,
    #[serde(default = "page_size")]
    limit: i64,
}

pub(super) fn page_size() -> i64 {
    50
}

#[derive(Serialize, FromRow)]
struct Resource {
    id: i32,
    uri: String,
    agent_id: i32,
    label: String,
    owner_label: Option<String>,
    source_kind: String,
    timezone: String,
    active: bool,
    writable: bool,
    created_at: DateTime<Utc>,
    updated_at: Option<DateTime<Utc>>,
}

async fn resources(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Query(search): Query<Search>,
) -> Result<Json<Vec<Resource>>, ApiError> {
    if search.query.chars().count() > 200 || search.skip < 0 || !(1..=500).contains(&search.limit) {
        return Err(invalid("Invalid Calendar resource search"));
    }
    let (mut tx, global) = begin(&state, &actor, &headers, false).await?;
    let query = search.query.trim();
    let pattern = format!(
        "%{}%",
        query
            .replace('/', "//")
            .replace('%', "/%")
            .replace('_', "/_")
    );
    let result = sqlx::query_as(
        "SELECT f.id, 'galaris://calendar/' || f.id AS uri, c.agent_id, f.label,
                f.owner_label, f.source_kind, f.timezone, f.active, f.writable, f.created_at, f.updated_at
         FROM public.calendar_feeds f JOIN public.connections c ON c.id=f.connection_id AND c.active
         JOIN public.agents a ON a.id=c.agent_id AND a.deleted_at IS NULL
         WHERE f.deleted_at IS NULL AND (a.user_id=$1 OR $2)
           AND ($3::boolean OR f.label ILIKE $4 ESCAPE '/' OR f.owner_label ILIKE $4 ESCAPE '/')
         ORDER BY f.label,f.id OFFSET $5 LIMIT $6",
    ).bind(actor.user.id).bind(global).bind(query.is_empty()).bind(pattern)
    .bind(search.skip).bind(search.limit).fetch_all(&mut *tx).await?;
    tx.commit().await?;
    Ok(Json(result))
}

async fn personal(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
) -> Result<Json<Vec<feeds::View>>, ApiError> {
    let (mut tx, _) = begin(&state, &actor, &headers, true).await?;
    let connection: i32 = sqlx::query_scalar(
        "INSERT INTO connections(service_id,user_id,active,singleton_key)
         SELECT id,$1,true,0 FROM services WHERE code='calendar' AND NOT can_disable
         ON CONFLICT(service_id,user_id,singleton_key) DO UPDATE SET active=true RETURNING id",
    )
    .bind(actor.user.id)
    .fetch_one(&mut *tx)
    .await?;
    let account = feeds::lock_account(&mut tx, connection, actor.user.id, false)
        .await?
        .ok_or_else(|| missing("Calendar connection not found"))?;
    feeds::ensure(&mut tx, connection, &account, state.encryption.as_deref()).await?;
    let views = feeds::list(&mut tx, actor.user.id, false, Some(connection), None, None)
        .await?
        .into_iter()
        .map(|feed| feed.project(state.encryption.as_deref(), true))
        .collect::<Result<Vec<_>, _>>()?;
    tx.commit().await?;
    Ok(Json(views))
}
