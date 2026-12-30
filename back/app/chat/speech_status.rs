//! Author-based speech discovery and playback for visible Chat messages.

use std::collections::{HashMap, HashSet};

use axum::{
    Json, Router,
    extract::{Path, Query, State, rejection::QueryRejection},
    http::StatusCode,
    routing::{get, post},
};
use serde::Deserialize;
use serde_json::{Value, json};
use sqlx::PgConnection;
use uuid::Uuid;

use super::{history_router::read_room_snapshot, recipients_router::authorize_snapshot};
use crate::{
    app::{
        agent::dialogue::human_dialogue_subset,
        connection::{messenger_account::{author_values, matches_protocol}, parameters},
        llm::setup_status::speech_agents,
        messenger::native_history,
        services::management_read::{is_sealed_connection_value, messenger_configurations},
    },
    core::{
        http::{ApiError, AppState},
        user::{Actor, LocalizedAccount},
    },
};

pub(super) mod playback;

pub(crate) fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/chat/rooms/{room_id}/speech/status", get(read))
        .route(
            "/api/chat/rooms/{room_id}/messages/{message_id}/speech",
            post(playback::synthesize),
        )
}

#[derive(Deserialize)]
struct Viewer {
    agent_id: Option<i32>,
}

async fn read(
    State(state): State<AppState>,
    LocalizedAccount(actor, headers): LocalizedAccount,
    Path(room): Path<Uuid>,
    query: Result<Query<Viewer>, QueryRejection>,
) -> Result<Json<Value>, ApiError> {
    let viewer = match query {
        Ok(Query(viewer)) if viewer.agent_id.is_none_or(|id| id > 0) => viewer,
        _ => {
            let _authorized = authorize_snapshot(&state, &actor, &headers, &["CHAT_ACCESS"]).await?;
            return Err(invalid_agent());
        }
    };
    read_room_snapshot(
        &state,
        &actor,
        &headers,
        room,
        viewer.agent_id,
        |db, _, actor, _| {
            Box::pin(async move {
                // Resolve ambiguities across all authors before restricting dialogue.
                let mut candidates = authors(db, room).await?;
                candidates.sort_unstable();
                candidates.dedup();
                let allowed =
                    human_dialogue_subset(db, actor.user.id, actor.role_id, &candidates).await?;
                let available = speech_agents(db, &allowed).await?;
                Ok(Json(json!({"available_agent_ids": available})))
            })
        },
    )
    .await
}

fn invalid_agent() -> ApiError {
    ApiError::new(StatusCode::UNPROCESSABLE_ENTITY, "Invalid agent_id.")
}

fn denied() -> ApiError {
    ApiError::new(StatusCode::FORBIDDEN, "Chat room access denied.")
}

async fn membership(
    db: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    actor: &Actor,
    room: Uuid,
    viewer: Option<i32>,
) -> Result<native_history::Membership, ApiError> {
    let user = actor.user.id;
    if let Some(id) = viewer {
        if id < 1 {
            return Err(invalid_agent());
        }
        super::access::managed_room(db, room, actor, id)
            .await?
            .ok_or_else(denied)?;
    }
    native_history::chat_membership(db, room, user, viewer)
        .await?
        .ok_or_else(denied)
}

async fn authors(db: &mut PgConnection, room: Uuid) -> Result<Vec<i32>, sqlx::Error> {
    let members = native_history::authors(db, room).await?;
    let mut ids = Vec::new();
    let mut unresolved: HashMap<i32, HashSet<String>> = HashMap::new();
    for (service, external, agent) in members {
        if let Some(id) = agent {
            ids.push(id);
        } else if !external.is_empty() {
            unresolved.entry(service).or_default().insert(external);
        }
    }

    // Historical bridge messages may predate persistent agent links. Resolve
    // all service mappings in this snapshot before querying any local value.
    let mut services: Vec<i32> = unresolved.keys().copied().collect();
    let configurations = messenger_configurations(db, &services).await?;
    services.clear();
    let mut names = Vec::new();
    let mut globals = HashMap::new();
    for (service, (config, settings)) in configurations {
        let role = if matches_protocol(config["service"].as_str().unwrap_or(""), "nextcloud_talk") {
            "login"
        } else {
            "user_id"
        };
        let name = config["param_map"][role]
            .as_str()
            .filter(|v| !v.is_empty())
            .unwrap_or(role);
        let definition = parameters::definition(&settings.schema, name);
        if definition.is_some_and(parameters::is_password) || parameters::is_local_scope(name) {
            continue;
        }
        let global = definition
            .and_then(|_| settings.globals.get(name))
            .and_then(|entry| {
                serde_json::from_value::<parameters::GlobalParam>(entry.clone()).ok()
            });
        if let Some(global) = global {
            globals.insert(service, global);
        }
        services.push(service);
        names.push(name.to_owned());
    }
    // A second agent matching the same sender disqualifies both, even if
    // only one is accessible to this viewer.
    let mut matches: HashMap<(i32, String), Option<i32>> = HashMap::new();
    for (service, agent, local) in author_values(db, &services, &names).await? {
        if let Some(value) = parameters::effective(local.as_deref(), globals.get(&service))
            && unresolved.get(&service).is_some_and(|senders| senders.contains(value))
            && !is_sealed_connection_value(value)
        {
            let found = matches.entry((service, value.to_owned())).or_insert(Some(agent));
            if *found != Some(agent) {
                *found = None;
            }
        }
    }
    ids.extend(matches.into_values().flatten());
    Ok(ids)
}

#[cfg(test)]
#[path = "tests/speech_status/mod.rs"]
mod tests;
