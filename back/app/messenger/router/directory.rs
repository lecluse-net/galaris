//! Shared management directory. Resolve authorization again after remote I/O
//! and preserve one row for each exact (connection, Messenger identity).
use super::*;
use crate::app::{
    connection::messenger_account::matches_protocol,
    messenger::{external_ingress::Scope, native_input, native_room, remote},
};
use caseless::Caseless;
use serde::Serialize;
use serde_json::json;
use sqlx::{Postgres, Transaction};
use std::collections::BTreeMap;
use uuid::Uuid;

type Tx<'a> = Transaction<'a, Postgres>;

#[derive(Deserialize)]
pub(super) struct Search {
    agent_id: i32,
    #[serde(default)]
    query: String,
}

#[derive(Serialize)]
pub(crate) struct DirectoryUser {
    pub(crate) id: Uuid,
    pub(crate) messaging_id: i32,
    pub(crate) service_id: i32,
    pub(crate) platform: String,
    pub(crate) external_id: String,
    pub(crate) user_id: String,
    pub(crate) display_name: String,
    pub(crate) agent_id: Option<i32>,
}

pub(super) async fn users(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    search: Result<Query<Search>, QueryRejection>,
) -> Result<Json<Vec<DirectoryUser>>, ApiError> {
    let invalid = || ApiError::new(StatusCode::UNPROCESSABLE_ENTITY, "Invalid directory search");
    let Query(search) = search.map_err(|_| invalid())?;
    if search.agent_id <= 0 || search.query.chars().count() > 500 || search.query.contains('\0') {
        return Err(invalid());
    }
    search_agent_users(
        &state,
        &actor,
        &headers,
        search.agent_id,
        &search.query,
        &["CONNECTION_ACCESS", "CONNECTION_EDIT"],
    )
    .await
    .map(Json)
}

pub(super) fn protocol(value: &str) -> Option<&'static str> {
    [
        "internal",
        "mail",
        "matrix",
        "nextcloud_talk",
        "one_bot",
        "telegram",
        "whatsapp",
    ]
    .into_iter()
    .find(|protocol| matches_protocol(value, protocol))
}

pub(crate) async fn active_messenger_route(
    tx: &mut Tx<'_>,
    agent: i32,
    connection: i32,
) -> Result<Option<(i32, String)>, sqlx::Error> {
    let configured = sqlx::query_scalar::<_, Option<String>>(
        "SELECT value FROM params WHERE name='MESSENGER_ENABLED_CHANNELS' FOR SHARE",
    )
    .fetch_optional(&mut **tx)
    .await?
    .flatten();
    let row=sqlx::query_as::<_,(i32,String,Option<String>)>(
        "SELECT s.id,s.code,coalesce(nullif(s.messenger_config->>'service',''),CASE WHEN nullif(s.mail_config,'null'::jsonb) IS NOT NULL THEN 'mail' END)
         FROM connections c JOIN agents a ON a.id=c.agent_id JOIN services s ON s.id=c.service_id
         WHERE c.agent_id=$1 AND c.id=$2 AND c.active AND a.deleted_at IS NULL FOR NO KEY UPDATE OF c FOR SHARE OF s,a")
        .bind(agent).bind(connection).fetch_optional(&mut **tx).await?;
    let Some((service, code, Some(raw))) = row else {
        return Ok(None);
    };
    let Some(kind) = protocol(&raw) else {
        return Ok(None);
    };
    if kind != "mail" && !catalogue::enabled(configured.as_deref()).contains(&kind) {
        return Ok(None);
    }
    if kind == "internal"
        && (code != "chat"
            || !native_input::connection_channel_enabled(tx, service, connection).await?)
    {
        return Ok(None);
    }
    Ok(Some((service, kind.to_owned())))
}

async fn authorized<'a>(
    state: &'a AppState,
    actor: &Actor,
    headers: &HeaderMap,
    agent: i32,
    privileges: &[&str],
) -> Result<Tx<'a>, ApiError> {
    let mut tx = state.pool.begin().await?;
    if !authorize::lock_any(&mut tx, actor.user.id, actor.role_id, privileges).await? {
        return Err(authorize::missing_privileges(headers, privileges));
    }
    let global =
        authorize::lock_any(&mut tx, actor.user.id, actor.role_id, &["AGENT_MANAGE_ALL"]).await?;
    let manager = sqlx::query_scalar::<_, i32>(
        "SELECT user_id FROM agents WHERE id=$1 AND deleted_at IS NULL FOR SHARE",
    )
    .bind(agent)
    .fetch_optional(&mut *tx)
    .await?;
    if !global && manager != Some(actor.user.id) {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "Agent outside management scope",
        ));
    }
    Ok(tx)
}

pub(crate) async fn search_agent_users(
    state: &AppState,
    actor: &Actor,
    headers: &HeaderMap,
    agent: i32,
    query: &str,
    privileges: &[&str],
) -> Result<Vec<DirectoryUser>, ApiError> {
    let mut tx = authorized(state, actor, headers, agent, privileges).await?;
    let configured = params::stored_value_in(&mut *tx, "MESSENGER_ENABLED_CHANNELS").await?;
    let enabled = catalogue::enabled(configured.as_deref());
    let accounts=sqlx::query_as::<_,(i32,i32,String)>(
        "SELECT c.id,s.id,s.messenger_config->>'service' FROM connections c JOIN services s ON s.id=c.service_id
         WHERE c.agent_id=$1 AND c.active AND s.messenger_config->>'service' IS NOT NULL ORDER BY c.id")
        .bind(agent).fetch_all(&mut *tx).await?;
    tx.commit().await?;
    let mut observations = Vec::new();
    for (connection_id, service_id, raw) in accounts {
        let Some(kind) = protocol(&raw).filter(|kind| enabled.contains(kind)) else {
            continue;
        };
        let scope = Scope {
            connection_id,
            service_id,
            agent_id: agent,
            protocol: kind,
        };
        if kind == "internal" {
            observations.push((scope, None, None, None));
            continue;
        }
        if !matches!(kind, "one_bot" | "matrix" | "nextcloud_talk") {
            continue;
        }
        let mut tx = authorized(state, actor, headers, agent, privileges).await?;
        if active_messenger_route(&mut tx, agent, connection_id).await?
            != Some((service_id, kind.to_string()))
        {
            continue;
        }
        tx.commit().await?;
        if kind == "one_bot" {
            if let Some((proof, reply)) =
                crate::bridge::one_bot::directory_with_proof(state, scope, Some(query.trim())).await
            {
                observations.push((scope, None, Some(proof), Some(reply)));
            }
        } else {
            let Some(account) = remote::Account::load(state, scope).await else {
                continue;
            };
            if let Some(reply) = remote::query(&account, Some(query.trim())).await {
                observations.push((scope, Some(account), None, Some(reply)));
            }
        }
    }
    let mut tx = authorized(state, actor, headers, agent, privileges).await?;
    let mut matches = Vec::new();
    for (scope, proof, one_bot, observation) in observations {
        if let Some(account) = one_bot {
            let Some(key) = state.encryption.as_deref() else { continue };
            if !account.current(&mut tx, key).await {
                continue;
            }
        }
        let Some((service, kind)) =
            active_messenger_route(&mut tx, agent, scope.connection_id).await?
        else {
            continue;
        };
        if service != scope.service_id || kind != scope.protocol {
            continue;
        }
        if let Some(account) = proof
            && !account.current(&mut tx).await
        {
            continue;
        }
        let identities = if let Some((own, _, users)) = observation {
            persist(&mut tx, service, &kind, &own, users).await?
        } else {
            native_room::directory::identities(&mut tx, agent, service, query, true, None)
                .await
                .map_err(|_| ApiError::internal())?
        };
        for entry in identities {
            matches.push(DirectoryUser {
                id: entry.id,
                user_id: entry.id.to_string(),
                messaging_id: scope.connection_id,
                service_id: service,
                platform: kind.clone(),
                external_id: entry.external_id,
                display_name: entry.display_name,
                agent_id: entry.agent_id,
            });
        }
    }
    tx.commit().await?;
    matches.sort_by_cached_key(|row| {
        (
            row.display_name
                .chars()
                .default_case_fold()
                .collect::<String>(),
            row.platform.clone(),
            row.messaging_id,
            row.id,
        )
    });
    Ok(matches)
}

async fn persist(
    tx: &mut Tx<'_>,
    service: i32,
    kind: &str,
    own: &str,
    users: Vec<(String, String)>,
) -> Result<Vec<native_room::directory::Identity>, sqlx::Error> {
    let mut unique = BTreeMap::new();
    for (external, name) in users {
        let external = external.trim();
        if external.is_empty()
            || external == own
            || external.contains('\0')
            || external.chars().count() > 512
            || name.contains('\0')
        {
            continue;
        }
        unique.insert(
            external.to_owned(),
            name.trim().chars().take(500).collect::<String>(),
        );
    }
    if unique.is_empty() {
        return Ok(vec![]);
    }
    let rows=unique.into_iter().map(|(external,name)|json!({"id":Uuid::new_v4(),"external_id":external,"display_name":name})).collect::<Vec<_>>();
    sqlx::query_as(include_str!("discover.sql"))
        .bind(service)
        .bind(if kind == "nextcloud_talk" {
            "login"
        } else {
            "user_id"
        })
        .bind(json!(rows))
        .fetch_all(&mut **tx)
        .await
}
