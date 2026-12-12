use serde::Serialize;
use sqlx::{Postgres, Transaction};

use crate::app::messenger::{native_input, native_room};

pub(super) const PLATFORM: &str = "internal";

#[derive(Serialize)]
pub(super) struct ReferrerOption {
    connection_id: i32,
    service_id: i32,
    platform: String,
    user_id: String,
    display_name: String,
    is_current_user: bool,
}

// Use the canonical Messenger connection gate (including forced service
// configuration), not raw Goal metadata or a provider supplied by the caller.
async fn live_connection(
    tx: &mut Transaction<'_, Postgres>,
    agent: i32,
) -> Result<Option<native_room::DirectConnection>, sqlx::Error> {
    if !native_input::channel_enabled(tx).await? {
        return Ok(None);
    }
    native_room::lock_connection(tx, agent).await
}

pub(super) async fn list(
    tx: &mut Transaction<'_, Postgres>,
    agent: i32,
    actor: i32,
    query: &str,
) -> Result<Vec<ReferrerOption>, sqlx::Error> {
    let Some(connection) = live_connection(tx, agent).await? else {
        return Ok(Vec::new());
    };
    use crate::app::contact::reachable::{Route, list_reachable_humans};
    let text = query
        .trim()
        .chars()
        .take(500)
        .collect::<String>()
        .to_lowercase();
    let terms: Vec<_> = text.split_whitespace().collect();
    let exact = text.split_once(':').is_some_and(|(kind, id)| {
        matches!(kind, "user" | "agent") && !id.is_empty() && id.bytes().all(|v| v.is_ascii_digit())
    });
    let humans: Vec<(uuid::Uuid, i32, String, String)> = sqlx::query_as(
        "SELECT m.id,u.id,m.external_id,coalesce(nullif(u.display_name,''),u.email)
         FROM public.users u
         JOIN public.messenger_users m ON m.service_id=$1 AND m.external_id='user:' || u.id::text
         WHERE u.is_active AND NOT u.invitation_pending AND NOT m.is_ai AND m.agent_id IS NULL
           AND m.deleted_at IS NULL AND (m.galaris_user_id IS NULL OR m.galaris_user_id=u.id)
           AND ($4::text IS NULL OR m.external_id=$4)
           AND EXISTS (
             SELECT FROM public.messenger_rooms r
             JOIN public.messenger_room_users member ON member.room_id=r.id AND member.user_id=m.id
             WHERE r.connection_id=$3 AND r.kind='direct' AND r.deleted_at IS NULL
           ) AND NOT EXISTS (
             SELECT FROM unnest($2::text[]) term
             WHERE strpos(lower(concat_ws(' ',u.display_name,u.email,m.external_id)),term)=0
           )",
    )
    .bind(connection.service_id())
    .bind(&terms)
    .bind(connection.connection_id())
    .bind(exact.then_some(text.as_str()))
    .fetch_all(&mut **tx)
    .await?;
    let routes = humans
        .into_iter()
        .map(
            |(messenger_user_id, user, external_id, display_name)| Route {
                connection_id: connection.connection_id(),
                service_id: connection.service_id(),
                platform: PLATFORM.to_owned(),
                messenger_user_id,
                external_id,
                display_name,
                galaris_user_id: Some(user),
                is_ai: false,
                agent_id: None,
            },
        )
        .collect();
    Ok(list_reachable_humans(tx, agent, routes)
        .await?
        .into_iter()
        .map(|human| ReferrerOption {
            connection_id: human.connection_id,
            service_id: human.service_id,
            platform: PLATFORM.to_owned(),
            user_id: human.user_id,
            display_name: human.display_name,
            is_current_user: human.galaris_user_id == Some(actor),
        })
        .collect())
}

pub(super) async fn lock_requester(
    tx: &mut Transaction<'_, Postgres>,
    agent: i32,
    connection_id: i32,
    identity: &str,
) -> Result<Option<i32>, sqlx::Error> {
    let Some(id) = identity
        .strip_prefix("user:")
        .and_then(|value| value.parse::<i32>().ok())
        .filter(|&id| id > 0 && identity == format!("user:{id}"))
    else {
        return Ok(None);
    };
    let Some(connection) = live_connection(tx, agent).await? else {
        return Ok(None);
    };
    if connection_id != connection.connection_id() {
        return Ok(None);
    }
    let usable: Option<bool> = sqlx::query_scalar(
        "SELECT NOT is_ai AND agent_id IS NULL AND deleted_at IS NULL
             AND (galaris_user_id IS NULL OR galaris_user_id=$3)
         FROM public.messenger_users WHERE service_id=$1 AND external_id=$2 FOR SHARE",
    )
    .bind(connection.service_id())
    .bind(identity)
    .bind(id)
    .fetch_optional(&mut **tx)
    .await?;
    if usable == Some(false) {
        return Ok(None);
    }
    sqlx::query_scalar(
        "SELECT id FROM public.users WHERE id=$1 AND is_active AND NOT invitation_pending FOR SHARE",
    )
    .bind(id)
    .fetch_optional(&mut **tx)
    .await
}

pub(super) async fn directory(
    tx: &mut Transaction<'_, Postgres>,
    agent: i32,
    actor: i32,
    users: Vec<crate::app::messenger::DirectoryUser>,
) -> Result<Vec<ReferrerOption>, sqlx::Error> {
    use crate::app::contact::reachable::{Route, list_reachable_humans};
    let ids = users.iter().map(|user| user.id).collect::<Vec<_>>();
    let records: Vec<(uuid::Uuid, i32, String, Option<i32>)> = sqlx::query_as(
        "SELECT id,service_id,external_id,galaris_user_id FROM public.messenger_users
         WHERE id=ANY($1) AND deleted_at IS NULL AND NOT is_ai AND agent_id IS NULL",
    )
    .bind(ids)
    .fetch_all(&mut **tx)
    .await?;
    let known = records
        .into_iter()
        .map(|(id, service, key, account)| ((id, service, key), account))
        .collect::<std::collections::HashMap<_, _>>();
    let mut routes = Vec::new();
    for user in users {
        if let Some(&account) = known.get(&(user.id, user.service_id, user.external_id.clone())) {
            routes.push(Route {
                connection_id: user.messaging_id,
                service_id: user.service_id,
                platform: user.platform,
                messenger_user_id: user.id,
                external_id: user.external_id,
                display_name: user.display_name,
                galaris_user_id: account,
                agent_id: user.agent_id,
                is_ai: false,
            });
        }
    }
    Ok(list_reachable_humans(tx, agent, routes)
        .await?
        .into_iter()
        .map(|human| ReferrerOption {
            connection_id: human.connection_id,
            service_id: human.service_id,
            platform: human.platform,
            user_id: human.user_id,
            display_name: human.display_name,
            is_current_user: human.galaris_user_id == Some(actor),
        })
        .collect())
}

pub(super) async fn resolve(
    tx: &mut Transaction<'_, Postgres>,
    agent: i32,
    connection: i32,
    identity: &str,
) -> Result<(Option<i32>, String), crate::core::http::ApiError> {
    use crate::core::http::ApiError;
    let missing = || {
        ApiError::new(
            axum::http::StatusCode::CONFLICT,
            "Messenger referrer unavailable",
        )
    };
    let (service, platform) = crate::app::messenger::active_messenger_route(tx, agent, connection)
        .await?
        .ok_or_else(missing)?;
    let account: Option<i32> = sqlx::query_scalar(
        "SELECT galaris_user_id FROM public.messenger_users
         WHERE service_id=$1 AND external_id=$2 AND NOT is_ai AND agent_id IS NULL
           AND deleted_at IS NULL FOR SHARE",
    )
    .bind(service)
    .bind(identity)
    .fetch_optional(&mut **tx)
    .await?
    .ok_or_else(missing)?;
    Ok((account, platform))
}
