//! Human participants must be reachable by the chosen agent. The execution
//! agent picker has a wider Process privilege set, but the same management scope.

use axum::{
    Json, Router,
    extract::{Query, State, rejection::QueryRejection},
    http::{HeaderMap, StatusCode},
    routing::get,
};
use serde::{Deserialize, Serialize};
use sqlx::{Postgres, Transaction};

use crate::{
    app::{
        contact::reachable::{self, Route},
        messenger,
    },
    core::{
        http::{ApiError, AppState},
        user::Actor,
    },
};

const EDIT: &[&str] = &["PROCESS_EDIT", "PROCESS_ADMIN"];
const EXECUTE: &[&str] = &[
    "PROCESS_READ",
    "PROCESS_EDIT",
    "PROCESS_LAUNCH",
    "PROCESS_ADMIN",
];

pub(super) fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/processes/internal/agents", get(agents))
        .route("/api/processes/internal/humans", get(humans))
}

#[derive(Serialize)]
struct Choice {
    id: i32,
    label: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    has_avatar: Option<bool>,
}

async fn scope(
    state: &AppState,
    actor: &Actor,
    headers: &HeaderMap,
    privileges: &[&str],
) -> Result<(Transaction<'static, Postgres>, bool), ApiError> {
    let mut tx = state
        .pool
        .begin_with("BEGIN ISOLATION LEVEL REPEATABLE READ")
        .await?;
    let (global, _) = super::run_access::Grants::require(&mut tx, actor, headers, privileges)
        .await?
        .management();
    Ok((tx, global))
}

async fn agents(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
) -> Result<Json<Vec<Choice>>, ApiError> {
    let (mut tx, global) = scope(&state, &actor, &headers, EXECUTE).await?;
    let rows = crate::app::agent::managed_options(&mut tx, actor.user.id, global).await?;
    tx.commit().await?;
    Ok(Json(
        rows.into_iter()
            .map(|(id, name, code, avatar)| {
                let label = name.trim();
                Choice {
                    id,
                    label: if label.is_empty() {
                        code
                    } else {
                        label.to_owned()
                    },
                    has_avatar: Some(avatar),
                }
            })
            .collect(),
    ))
}

#[derive(Deserialize)]
struct HumanQuery {
    agent_id: i32,
}

async fn humans(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    query: Result<Query<HumanQuery>, QueryRejection>,
) -> Result<Json<Vec<Choice>>, ApiError> {
    let agent = query
        .ok()
        .map(|q| q.agent_id)
        .filter(|id| *id > 0)
        .ok_or_else(|| ApiError::new(StatusCode::UNPROCESSABLE_ENTITY, "Invalid agent_id"))?;
    // Messenger verifies scope before discovery and when recording identities.
    let users = messenger::search_agent_users(&state, &actor, &headers, agent, "", EDIT).await?;
    let (mut tx, global) = scope(&state, &actor, &headers, EDIT).await?;
    actor.lock_identity(&mut tx, &headers).await?;
    if !global && !crate::app::agent::managed(&mut *tx, agent, actor.user.id, false).await? {
        return Err(ApiError::new(StatusCode::FORBIDDEN, "Agent outside management scope"));
    }
    let choices = human_choices(&mut tx, agent, users).await?;
    tx.commit().await?;
    Ok(Json(choices))
}

async fn human_choices(
    tx: &mut Transaction<'_, Postgres>,
    agent: i32,
    users: Vec<messenger::DirectoryUser>,
) -> Result<Vec<Choice>, sqlx::Error> {
    let rows = messenger::human_directory_users(tx, agent, users).await?;
    let routes = rows
        .into_iter()
        .map(
            |(
                connection_id,
                service_id,
                platform,
                messenger_user_id,
                external_id,
                display_name,
                galaris_user_id,
            )| Route {
                connection_id,
                service_id,
                platform,
                messenger_user_id,
                external_id,
                display_name,
                galaris_user_id,
                is_ai: false,
                agent_id: None,
            },
        )
        .collect();
    // Resolve private aliases before filtering by local account, as several
    // remote identities can belong to one canonical contact.
    let humans = reachable::list_reachable_humans(tx, agent, routes).await?;
    let ids = humans
        .iter()
        .filter_map(|h| h.galaris_user_id)
        .collect::<Vec<_>>();
    let mut active = crate::core::user::active_ids(tx, &ids).await?;
    Ok(humans
        .into_iter()
        .filter_map(|human| {
            let id = human.galaris_user_id?;
            active.remove(&id).then_some(Choice {
                id,
                label: human.display_name,
                has_avatar: None,
            })
        })
        .collect())
}

#[cfg(test)]
#[path = "tests/people/mod.rs"]
mod tests;
