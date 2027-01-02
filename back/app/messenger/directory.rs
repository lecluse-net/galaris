//! Shared management directory. Resolve authorization again after remote I/O
//! and preserve one row for each exact (connection, Messenger identity).
use super::{catalogue, external_ingress::Scope, native_input, native_room, remote};
use crate::core::{
    authorize,
    http::{ApiError, AppState},
    params,
    user::Actor,
};
use axum::http::{HeaderMap, StatusCode};
use caseless::Caseless;
use serde::Serialize;
use serde_json::json;
use sqlx::{Postgres, Transaction};
use std::collections::BTreeMap;
use uuid::Uuid;

type Tx<'a> = Transaction<'a, Postgres>;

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

pub(crate) async fn active_messenger_route(
    tx: &mut Tx<'_>,
    agent: i32,
    connection: i32,
) -> Result<Option<(i32, String)>, sqlx::Error> {
    Ok(active_messenger_routes(tx, agent, &[connection])
        .await?
        .remove(&connection))
}

/// Lock the requested routes together, in connection order. A result applies
/// only to the caller's transaction and the exact agent, service and channel.
pub(crate) async fn active_messenger_routes(
    tx: &mut Tx<'_>,
    agent: i32,
    connections: &[i32],
) -> Result<BTreeMap<i32, (i32, String)>, sqlx::Error> {
    if connections.is_empty() {
        return Ok(BTreeMap::new());
    }
    let channels = catalogue::lock_channels(tx).await?;
    let enabled = catalogue::enabled(channels.as_deref());
    let accounts = sqlx::query_as::<_, (i32, i32, String, Option<String>)>(
        "SELECT c.id, s.id, s.code, coalesce(nullif(s.messenger_config->>'service',''),
                CASE WHEN nullif(s.mail_config,'null'::jsonb) IS NOT NULL THEN 'mail' END)
         FROM public.connections c
         JOIN public.agents a ON a.id=c.agent_id AND a.deleted_at IS NULL
         JOIN public.services s ON s.id=c.service_id
         WHERE c.agent_id=$1 AND c.id=ANY($2) AND c.active
         ORDER BY c.id FOR NO KEY UPDATE OF c FOR SHARE OF s,a",
    )
    .bind(agent)
    .bind(connections)
    .fetch_all(&mut **tx)
    .await?;
    let mut routes = BTreeMap::new();
    let mut native = Vec::new();
    for (connection, service, code, configured) in accounts {
        let Some(kind) = configured.as_deref().and_then(catalogue::protocol) else {
            continue;
        };
        if kind != "mail" && !enabled.contains(&kind) {
            continue;
        }
        if kind == "internal" {
            if code == "chat" {
                native.push((service, connection));
            }
        } else {
            routes.insert(connection, (service, kind.to_owned()));
        }
    }
    for (service, connection) in native_input::enabled_connections(tx, &native).await? {
        routes.insert(connection, (service, "internal".to_owned()));
    }
    Ok(routes)
}

/// Distinguish an unknown identifier from a deleted or automated identity.
/// Callers still decide whether the local user must be present or match.
pub(crate) async fn lock_human_binding(
    db: &mut sqlx::PgConnection,
    service: i32,
    key: &str,
) -> Result<Option<(bool, Option<i32>)>, sqlx::Error> {
    sqlx::query_as(
        "SELECT NOT is_ai AND agent_id IS NULL AND deleted_at IS NULL, galaris_user_id
         FROM public.messenger_users WHERE service_id=$1 AND external_id=$2 FOR SHARE",
    )
    .bind(service)
    .bind(key)
    .fetch_optional(db)
    .await
}

type HumanRoute = (i32, i32, String, Uuid, String, String, Option<i32>);

/// Revalidate observations before a process can use an address. Chat's broad
/// directory requires a direct room. Remote observations keep their own route.
pub(crate) async fn human_directory_users(
    tx: &mut Tx<'_>,
    agent: i32,
    mut users: Vec<DirectoryUser>,
) -> Result<Vec<HumanRoute>, sqlx::Error> {
    users.retain(|user| user.agent_id.is_none());
    let mut connections: Vec<_> = users.iter().map(|user| user.messaging_id).collect();
    connections.sort_unstable();
    connections.dedup();
    let live = active_messenger_routes(tx, agent, &connections).await?;
    users.retain(|user| {
        live.get(&user.messaging_id)
            .is_some_and(|(service, platform)| {
                *service == user.service_id && *platform == user.platform
            })
    });
    if users.is_empty() {
        return Ok(Vec::new());
    }
    sqlx::query_as(
        "SELECT d.messaging_id,d.service_id,d.platform,m.id,m.external_id,d.display_name,m.galaris_user_id
         FROM jsonb_to_recordset($1) AS d(messaging_id integer,service_id integer,platform text,
                                         id uuid,external_id text,display_name text)
         JOIN public.messenger_users m ON m.id=d.id AND m.service_id=d.service_id AND m.external_id=d.external_id
         WHERE m.deleted_at IS NULL AND NOT m.is_ai AND m.agent_id IS NULL
           AND (d.platform <> 'internal' OR EXISTS (
             SELECT FROM public.messenger_rooms r
             JOIN public.messenger_room_users member ON member.room_id=r.id AND member.user_id=m.id
             WHERE r.connection_id=d.messaging_id AND r.kind='direct' AND r.deleted_at IS NULL))",
    )
    .bind(sqlx::types::Json(users))
    .fetch_all(&mut **tx)
    .await
}

async fn authorized<'a>(
    state: &'a AppState,
    actor: &Actor,
    headers: &HeaderMap,
    agent: i32,
    privileges: &[&str],
) -> Result<Tx<'a>, ApiError> {
    let mut tx = state.pool.begin().await?;
    let mut requested = privileges.to_vec();
    requested.push("AGENT_MANAGE_ALL");
    let grants =
        authorize::lock_granted_codes_in(&mut tx, actor.user.id, actor.role_id, &requested).await?;
    if !privileges.iter().any(|code| grants.contains(*code)) {
        return Err(authorize::missing_privileges(headers, privileges));
    }
    let manager = crate::app::agent::lock_manager(&mut tx, agent).await?;
    if !grants.contains("AGENT_MANAGE_ALL") && manager != Some(actor.user.id) {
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
    let configured = params::stored_value_in(&mut *tx, catalogue::CHANNELS).await?;
    let enabled = catalogue::enabled(configured.as_deref());
    let accounts=sqlx::query_as::<_,(i32,i32,String)>(
        "SELECT c.id,s.id,s.messenger_config->>'service' FROM connections c JOIN services s ON s.id=c.service_id
         WHERE c.agent_id=$1 AND c.active AND s.messenger_config->>'service' IS NOT NULL ORDER BY c.id")
        .bind(agent).fetch_all(&mut *tx).await?;
    tx.commit().await?;
    let mut observations = Vec::new();
    for (connection_id, service_id, raw) in accounts {
        let Some(kind) = catalogue::protocol(&raw).filter(|kind| enabled.contains(kind)) else {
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
        if !matches!(kind, "one_bot" | "matrix") && Some(kind) != crate::modules::ROOM_PROTOCOL {
            continue;
        }
        // Reconfirm the manager before each network wait. Both transport
        // loaders then lock the exact scope before revealing credentials.
        authorized(state, actor, headers, agent, privileges)
            .await?
            .commit()
            .await?;
        if kind == "one_bot" {
            if let Some((proof, reply)) =
                super::adapters::one_bot::directory_with_proof(state, scope, Some(query.trim())).await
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
        // A transport proof rechecks and locks the same active route, including
        // the channel, before any identity is written. Native Chat has no proof.
        let service = scope.service_id;
        let kind = scope.protocol;
        let current = if let Some(account) = one_bot {
            let Some(key) = state.encryption.as_deref() else {
                continue;
            };
            account.current(&mut tx, key).await
        } else if let Some(account) = proof {
            account.current(&mut tx).await
        } else {
            kind == "internal"
                && active_messenger_route(&mut tx, agent, scope.connection_id).await?
                    == Some((service, kind.to_owned()))
        };
        if !current {
            continue;
        }
        let identities = if let Some((own, _, users)) = observation {
            persist(&mut tx, service, kind, &own, users).await?
        } else {
            native_room::directory::identities(&mut tx, agent, service, query, true)
                .await
                .map_err(|_| ApiError::internal())?
        };
        for entry in identities {
            matches.push(DirectoryUser {
                id: entry.id,
                user_id: entry.id.to_string(),
                messaging_id: scope.connection_id,
                service_id: service,
                platform: kind.to_owned(),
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
    let rows = unique.into_iter().map(|(external, name)| {
        json!({"id":Uuid::new_v4(),"external_id":external,"display_name":name})
    }).collect::<Vec<_>>();
    sqlx::query_as(include_str!("directory/discover.sql"))
        .bind(service)
        .bind(super::text::author_parameter(kind))
        .bind(sqlx::types::Json(rows))
        .fetch_all(&mut **tx)
        .await
}

use crate::app::process::capabilities::{DIRECTORY, ResolveDirectory};

pub(crate) fn subscribe_to_process() {
    crate::app::process::capabilities::VISIBLE_ROOMS.subscribe(|(db, viewer, ids)| Box::pin(async move {
        sqlx::query_scalar("SELECT room.id FROM public.messenger_rooms room WHERE room.id=ANY($1)
             AND room.deleted_at IS NULL AND room.conversation_type='text' AND EXISTS (
               SELECT FROM public.messenger_room_users m
               JOIN public.messenger_users i ON i.id=m.user_id AND NOT i.is_ai AND i.deleted_at IS NULL
               JOIN public.connections c ON c.id=room.connection_id AND c.service_id=i.service_id
               JOIN public.services s ON s.id=c.service_id
               WHERE m.room_id=room.id AND (i.galaris_user_id=$2 OR
                   (s.code='chat' AND i.galaris_user_id IS NULL AND i.external_id='user:'||$2::integer::text))
             )").bind(ids).bind(viewer).fetch_all(db).await
    })).expect("unique question room responder");
    DIRECTORY.subscribe(|(state, actor, headers, agent, privileges)| Box::pin(async move {
        let users = search_agent_users(state, actor, headers, agent, "", privileges).await?;
        let resolve: ResolveDirectory = Box::new(move |tx| Box::pin(human_choices(tx, agent, users)));
        Ok(resolve)
    })).expect("unique process directory responder");
}

async fn human_choices(
    tx: &mut Transaction<'_, Postgres>,
    agent: i32,
    users: Vec<DirectoryUser>,
) -> Result<Vec<(i32, String)>, sqlx::Error> {
    use crate::app::contact::reachable::{self, Route};
    let rows = human_directory_users(tx, agent, users).await?;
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
            active.remove(&id).then_some((id, human.display_name))
        })
        .collect())
}
