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
    app::process::capabilities::DIRECTORY,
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
    let resolve = DIRECTORY.emit((&state, &actor, &headers, agent, EDIT)).await
        .map_err(|_| ApiError::internal())??;
    let (mut tx, global) = scope(&state, &actor, &headers, EDIT).await?;
    actor.lock_identity(&mut tx, &headers).await?;
    if !global && !crate::app::agent::managed(&mut *tx, agent, actor.user.id, false).await? {
        return Err(ApiError::new(StatusCode::FORBIDDEN, "Agent outside management scope"));
    }
    let choices = resolve(&mut tx).await?.into_iter()
        .map(|(id, label)| Choice { id, label, has_avatar: None }).collect();
    tx.commit().await?;
    Ok(Json(choices))
}

#[cfg(all(test, galaris_server))]
#[path = "tests/people/mod.rs"]
mod tests;
