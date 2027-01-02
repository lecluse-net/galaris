//! Calendar management routes use the human's selected role and agent ownership.

#[cfg(test)]
#[path = "tests/router/mod.rs"]
mod tests;

use axum::{
    Json, Router,
    extract::{Path, Query, State},
    http::{HeaderMap, StatusCode},
    routing::{get, post},
};
use serde::Deserialize;
use sqlx::{Postgres, Transaction};

use super::{dispatch, event_commands, event_read, execution_read, feed_commands, feeds, journal};
use crate::app::calendar::connection as calendar;
use crate::core::{
    authorize,
    http::{ApiError, AppState},
    user::Actor,
};

const READ: &[&str] = &["CALENDAR_ACCESS", "CALENDAR_EDIT"];
const EDIT: &[&str] = &["CALENDAR_EDIT"];
const GLOBAL: &str = "AGENT_MANAGE_ALL";
const PROCESS_LAUNCH: &[&str] = &["PROCESS_LAUNCH", "PROCESS_ADMIN"];
const PROCESS_LINK: &[&str] = &["PROCESS_READ", "PROCESS_EDIT", "PROCESS_LAUNCH", "PROCESS_ADMIN"];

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
        .route("/api/calendars/{id}/import", post(event_commands::import_ics))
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
    let (tx, global, _) = authorized(state, actor, headers, READ, provision, &[]).await?;
    Ok((tx, global))
}

pub(super) async fn begin_edit<'a>(
    state: &'a AppState,
    actor: &Actor,
    headers: &HeaderMap,
) -> Result<(Transaction<'a, Postgres>, bool), ApiError> {
    let (tx, global, _) = authorized(state, actor, headers, EDIT, true, &[]).await?;
    Ok((tx, global))
}

/// Process details and process launches have distinct permissions. Resolve
/// them together with the calendar scope in the current transaction.
pub(super) async fn begin_execution<'a>(
    state: &'a AppState,
    actor: &Actor,
    headers: &HeaderMap,
    write: bool,
) -> Result<(Transaction<'a, Postgres>, bool, bool), ApiError> {
    let (required, process) = if write { (EDIT, PROCESS_LAUNCH) } else { (READ, PROCESS_LINK) };
    authorized(state, actor, headers, required, write, process).await
}

async fn authorized<'a>(
    state: &'a AppState,
    actor: &Actor,
    headers: &HeaderMap,
    required: &[&str],
    writable: bool,
    process: &[&str],
) -> Result<(Transaction<'a, Postgres>, bool, bool), ApiError> {
    let mut tx = if writable {
        state.pool.begin().await?
    } else {
        state.pool.begin_with("BEGIN ISOLATION LEVEL REPEATABLE READ READ ONLY").await?
    };
    let mut codes = required.to_vec();
    codes.push(GLOBAL);
    codes.extend_from_slice(process);
    let grants = if writable {
        // Provisioning, projection and edits keep the selected role's
        // grants stable through commit.
        authorize::lock_granted_codes_in(&mut tx, actor.user.id, actor.role_id, &codes).await?
    } else {
        authorize::granted_codes_in(&mut *tx, actor, &codes).await?
    };
    if !required.iter().any(|code| grants.contains(*code)) {
        return Err(authorize::missing_privileges(headers, required));
    }
    Ok((tx, grants.contains(GLOBAL), process.iter().any(|code| grants.contains(*code))))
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
        if !crate::app::agent::managed(&mut *tx, agent, actor.user.id, global).await? {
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

async fn connection_options(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
) -> Result<Json<Vec<calendar::CalendarConnectionOption>>, ApiError> {
    let (mut tx, global) = begin(&state, &actor, &headers, false).await?;
    let options = calendar::options_for_manager(&mut tx, actor.user.id, global).await?;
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

async fn resources(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Query(search): Query<Search>,
) -> Result<Json<Vec<super::resources::Resource>>, ApiError> {
    if search.query.contains('\0') || search.skip < 0 || search.limit < 1 {
        return Err(invalid("Invalid Calendar resource search"));
    }
    let (mut tx, global) = begin(&state, &actor, &headers, false).await?;
    let result = super::resources::managed(
        &mut tx, actor.user.id, global, search.query.trim(), search.skip, search.limit,
    ).await?;
    tx.commit().await?;
    Ok(Json(result))
}

async fn personal(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
) -> Result<Json<Vec<feeds::View>>, ApiError> {
    let (mut tx, _) = begin(&state, &actor, &headers, true).await?;
    let (feeds, changed) = feeds::personal(&mut tx, actor.user.id).await?;
    let views = feeds.into_iter()
        .map(|feed| feed.project(state.encryption.as_deref(), true))
        .collect::<Result<Vec<_>, _>>()?;
    if changed {
        crate::core::store::commit(tx, &state.pool, &["connections"]).await?;
    } else {
        tx.commit().await?;
    }
    Ok(Json(views))
}
