//! Speech discovery follows the authors of the room journal. It does not
//! contact a speech provider or expose the agent's voice or credentials.

use std::collections::{HashMap, HashSet};

use axum::{
    Json, Router,
    extract::{Path, Query, State, rejection::QueryRejection},
    http::StatusCode,
    routing::get,
};
use serde::Deserialize;
use serde_json::{Value, json};
use sqlx::PgConnection;
use uuid::Uuid;

use super::{message_router::lock_chat_grant, recipients_router::authorize_snapshot};
use crate::{
    app::{
        agent::dialogue::human_dialogue_scope,
        connection::{messenger_account::matches_protocol, parameters},
        messenger::{native_history, native_preferences},
        services::management_read::{connection_configuration, is_sealed_connection_value},
    },
    core::{
        authorize,
        http::{ApiError, AppState},
        user::LocalizedAccount,
    },
};

pub(crate) fn routes() -> Router<AppState> {
    Router::new().route("/api/chat/rooms/{room_id}/speech/status", get(read))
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
    let mut db = authorize_snapshot(&state, &actor, &headers, &["CHAT_ACCESS"]).await?;
    let invalid = || ApiError::new(StatusCode::UNPROCESSABLE_ENTITY, "Invalid agent_id.");
    let denied = || ApiError::new(StatusCode::FORBIDDEN, "Chat room access denied.");
    let Query(viewer) = query.map_err(|_| invalid())?;
    let user = actor.user.id;
    match viewer.agent_id {
        Some(id) if id < 1 => return Err(invalid()),
        Some(id) => {
            if lock_chat_grant(&mut db, &actor, "CHAT_IMPERSONATE")
                .await?
                .is_none()
            {
                return Err(denied());
            }
            let global =
                authorize::lock_any(&mut db, user, actor.role_id, &["AGENT_MANAGE_ALL"]).await?;
            native_history::managed_viewer_room(&mut db, room, id, user, global).await?
        }
        None => native_preferences::conversation_agent(&mut db, room, user).await?,
    }
    .ok_or_else(denied)?;
    let allowed = human_dialogue_scope(&mut db, user, actor.role_id).await?;
    let authors = authors(&mut db, room).await?;
    let available = speech_agents(&mut db, &authors, &allowed).await?;
    db.commit().await?;
    Ok(Json(json!({"available_agent_ids": available})))
}

pub(super) async fn speech_agents(
    db: &mut PgConnection,
    authors: &[i32],
    allowed: &[i32],
) -> Result<Vec<i32>, sqlx::Error> {
    // The Python speech endpoint supports all OpenAI-compatible providers and
    // the registered bridge keys below. Realtime-only voices do not provide MP3.
    sqlx::query_scalar(
        "SELECT a.id FROM public.agents a
         JOIN public.llms m ON m.id::text = substring(trim(a.voice) FROM '^tts:0*([1-9][0-9]*)$')
         JOIN public.llm_providers p ON p.id=m.llm_provider_id
         WHERE a.id=ANY($1) AND a.id=ANY($2) AND a.deleted_at IS NULL
           AND m.deleted_at IS NULL AND m.service_capabilities ? 'speech'
           AND p.deleted_at IS NULL AND p.is_active
           AND (p.provider_type='openai_compatible' OR
                coalesce(nullif(p.catalog_code,''),p.provider_type) IN
                ('azure-speech','elevenlabs','gemini','google-cloud-tts','huggingface'))
         ORDER BY a.id",
    )
    .bind(authors)
    .bind(allowed)
    .fetch_all(db)
    .await
}

async fn authors(db: &mut PgConnection, room: Uuid) -> Result<Vec<i32>, sqlx::Error> {
    let members: Vec<(i32, String, Option<i32>)> = sqlx::query_as(
        "WITH authors AS (
             SELECT DISTINCT CASE WHEN direction='inbound' THEN user_id
                                  ELSE metadata->>'sender_id' END AS external_id
             FROM public.messenger_messages WHERE messenger_room_id=$1 AND deleted_at IS NULL
         )
         SELECT u.service_id,u.external_id,u.agent_id FROM authors
         JOIN public.messenger_room_users m ON m.room_id=$1
         JOIN public.messenger_users u ON u.id=m.user_id AND u.external_id=authors.external_id
         WHERE u.deleted_at IS NULL AND (u.agent_id IS NULL OR u.is_ai)",
    )
    .bind(room)
    .fetch_all(&mut *db)
    .await?;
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
    // each service once and reject ambiguous matches before filtering by scope.
    for (service, senders) in unresolved {
        let config: Option<Value> =
            sqlx::query_scalar("SELECT messenger_config FROM public.services WHERE id=$1")
                .bind(service)
                .fetch_one(&mut *db)
                .await?;
        let config = config.unwrap_or(Value::Null);
        let role = if matches_protocol(config["service"].as_str().unwrap_or(""), "nextcloud_talk") {
            "login"
        } else {
            "user_id"
        };
        let name = config["param_map"][role]
            .as_str()
            .filter(|v| !v.is_empty())
            .unwrap_or(role);
        let Some(settings) = connection_configuration(db, service).await? else {
            continue;
        };
        let definition = parameters::definition(&settings.schema, name);
        if definition.is_some_and(parameters::is_password) || parameters::is_local_scope(name) {
            continue;
        }
        let global = definition
            .and_then(|_| settings.globals.get(name))
            .and_then(|entry| {
                serde_json::from_value::<parameters::GlobalParam>(entry.clone()).ok()
            });
        let accounts: Vec<(i32, Option<String>)> = sqlx::query_as(
            "SELECT c.agent_id,p.param_value FROM public.connections c
             LEFT JOIN public.connection_params p ON p.connection_id=c.id AND p.param_name=$2
             WHERE c.service_id=$1",
        )
        .bind(service)
        .bind(name)
        .fetch_all(&mut *db)
        .await?;
        let mut matches: HashMap<String, HashSet<i32>> = HashMap::new();
        for (agent, local) in accounts {
            if let Some(value) = parameters::effective(local.as_deref(), global.as_ref())
                && senders.contains(value)
                && !is_sealed_connection_value(value)
            {
                matches.entry(value.to_owned()).or_default().insert(agent);
            }
        }
        for found in matches.into_values().filter(|set| set.len() == 1) {
            ids.extend(found);
        }
    }
    Ok(ids)
}

#[cfg(test)]
mod tests;
