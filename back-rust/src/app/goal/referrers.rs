use serde::Serialize;
use sqlx::{Postgres, Transaction};

use crate::app::messenger::{native_input, native_room};

pub(super) const PLATFORM: &str = "internal";

#[derive(Serialize)]
pub(super) struct ReferrerOption {
    connection_id: i32,
    service_id: i32,
    platform: &'static str,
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
    let terms: Vec<_> = query.split_whitespace().map(str::to_lowercase).collect();
    let humans: Vec<(i32, String)> = sqlx::query_as(
        "SELECT u.id, coalesce(nullif(u.display_name,''),u.email)
         FROM public.users u
         LEFT JOIN public.messenger_users m ON m.service_id=$1 AND m.external_id='user:' || u.id::text
         WHERE u.is_active AND NOT u.invitation_pending AND (
             m.id IS NULL OR (NOT m.is_ai AND m.agent_id IS NULL AND m.deleted_at IS NULL
                               AND (m.galaris_user_id IS NULL OR m.galaris_user_id=u.id))
         ) AND NOT EXISTS (
              SELECT 1 FROM unnest($2::text[]) term
              WHERE strpos(lower(concat_ws(' ',u.display_name,u.email,'user:' || u.id::text)),term)=0
         )
         ORDER BY (u.id=$3) DESC, lower(coalesce(nullif(u.display_name,''),u.email)), u.id LIMIT 50",
    )
    .bind(connection.service_id())
    .bind(&terms)
    .bind(actor)
    .fetch_all(&mut **tx)
    .await?;
    Ok(humans
        .into_iter()
        .map(|(id, display_name)| ReferrerOption {
            connection_id: connection.connection_id(),
            service_id: connection.service_id(),
            platform: PLATFORM,
            user_id: format!("user:{id}"),
            display_name,
            is_current_user: id == actor,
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
