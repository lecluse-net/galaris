//! Talk checkpoints are independent of passive room imports. The receiver
//! holds the current account lock through every checkpoint and journal write.
use super::{Scope, Tx};
use crate::app::connection::messenger_account::matches_protocol;
use serde_json::{Value, json};
use sqlx::PgPool;
use uuid::Uuid;

/// Discovery can scan all configured receivers or the authorized room page.
/// These identifiers confer no authority. Account::load and Account::current
/// verify settings and credentials before and after each network operation.
pub(crate) async fn scopes(
    pool: &PgPool,
    connections: Option<&[i32]>,
) -> Result<Vec<Scope>, sqlx::Error> {
    let accounts = sqlx::query_as::<_, (i32, i32, i32, String)>(
        "SELECT c.id,c.service_id,c.agent_id,s.messenger_config->>'service'
         FROM public.connections c JOIN public.services s ON s.id=c.service_id
         JOIN public.agents a ON a.id=c.agent_id AND a.deleted_at IS NULL
         WHERE c.active AND s.messenger_config->>'service' IS NOT NULL
           AND ($1::int[] IS NULL OR (c.id=ANY($1) AND s.code <> 'chat'))
           AND EXISTS(SELECT FROM public.params WHERE name='MESSENGER_ENABLED_CHANNELS'
             AND CASE WHEN pg_input_is_valid(value,'jsonb')
                 THEN value::jsonb @> '[\"nextcloud_talk\"]'::jsonb ELSE false END)",
    )
    .bind(connections)
    .fetch_all(pool)
    .await?;
    let protocol = "nextcloud_talk";
    Ok(accounts
        .into_iter()
        .filter_map(|(connection_id, service_id, agent_id, configured)| {
            matches_protocol(&configured, protocol).then_some(Scope {
                connection_id,
                service_id,
                agent_id,
                protocol,
            })
        })
        .collect())
}

pub(crate) async fn bound(
    db: &mut Tx<'_>,
    scope: Scope,
    identity: &str,
) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT EXISTS(SELECT FROM public.messenger_listener_state
         WHERE connection_id=$1 AND protocol_cursors#>>'{talk_live,account}'=$2)",
    )
    .bind(scope.connection_id)
    .bind(identity)
    .fetch_one(&mut **db)
    .await
}

pub(crate) async fn checkpoint(pool: &PgPool, scope: Scope) -> Result<Option<Value>, sqlx::Error> {
    Ok(sqlx::query_scalar::<_, Option<Value>>(
        "SELECT protocol_cursors->'talk_live' FROM public.messenger_listener_state WHERE connection_id=$1",
    )
    .bind(scope.connection_id)
    .fetch_optional(pool)
    .await?
    .flatten())
}

pub(crate) async fn reconcile_rooms(
    db: &mut Tx<'_>,
    scope: Scope,
    previous: Option<&Value>,
    snapshot: &Value,
) -> Result<bool, sqlx::Error> {
    let updated = sqlx::query(
        "INSERT INTO public.messenger_listener_state AS s(connection_id,platform,protocol_cursors,available)
         VALUES($1,'nextcloud_talk',jsonb_build_object('talk_live',$2::jsonb),true)
         ON CONFLICT(connection_id) DO UPDATE SET protocol_cursors=s.protocol_cursors||excluded.protocol_cursors,
            updated_at=clock_timestamp(),available=true
         WHERE s.protocol_cursors->'talk_live' IS NOT DISTINCT FROM $3::jsonb",
    )
    .bind(scope.connection_id)
    .bind(snapshot)
    .bind(previous)
    .execute(&mut **db)
    .await?;
    Ok(updated.rows_affected() == 1)
}

pub(crate) async fn advance(
    db: &mut Tx<'_>,
    scope: Scope,
    token: &str,
    identity: &str,
    prior: Option<u64>,
    cursor: i64,
) -> Result<bool, sqlx::Error> {
    let updated = sqlx::query(
        "UPDATE public.messenger_listener_state SET protocol_cursors=jsonb_set(
            protocol_cursors,ARRAY['talk_live','rooms',$2::text],to_jsonb($3::bigint)),
            last_event_at=clock_timestamp(),updated_at=clock_timestamp(),available=true
         WHERE connection_id=$1 AND protocol_cursors#>>'{talk_live,account}'=$4
           AND protocol_cursors#>ARRAY['talk_live','rooms',$2::text] IS NOT DISTINCT FROM $5::jsonb",
    )
    .bind(scope.connection_id)
    .bind(token)
    .bind(cursor)
    .bind(identity)
    .bind(prior.map(|n| json!(n)))
    .execute(&mut **db)
    .await?;
    Ok(updated.rows_affected() == 1)
}

pub(crate) async fn awaiting_receipt(
    db: &mut Tx<'_>,
    scope: Scope,
    token: &str,
    sender: &str,
) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT EXISTS(SELECT FROM public.messenger_interactions i
         JOIN public.messenger_rooms r ON i.room_id=r.id::text AND i.connection_id=r.connection_id
         WHERE i.connection_id=$1 AND r.external_id=$2 AND i.user_id=$3 AND i.status='PENDING'
           AND i.expires_at>clock_timestamp() AND i.metadata ? 'nextcloud_talk_delivery')",
    )
    .bind(scope.connection_id)
    .bind(token)
    .bind(sender)
    .fetch_one(&mut **db)
    .await
}

/// A concurrent passive import may have inserted the provider message.
/// Mark only an identical receipt and exclude all captions from text admission.
pub(crate) async fn observe_import(
    db: &mut Tx<'_>,
    scope: Scope,
    source: Uuid,
    parent: Option<&str>,
    text: &str,
) -> Result<bool, sqlx::Error> {
    let text_only = sqlx::query_scalar::<_, bool>(
        "UPDATE public.messenger_messages
         SET reply_to=$2,metadata=metadata||jsonb_build_object('rust_external_observation',true)
         WHERE id=$1 AND text=$3 AND connection_id=$4 AND (reply_to IS NULL OR reply_to IS NOT DISTINCT FROM $2)
           AND status='received' AND deleted_at IS NULL AND NOT metadata ? 'native_goal_reply'
         RETURNING NOT EXISTS(SELECT FROM public.messenger_message_files link
            JOIN public.messenger_files f ON f.id=link.file_id
            WHERE link.message_id=$1 AND f.connection_id=$4 AND f.deleted_at IS NULL)",
    )
    .bind(source)
    .bind(parent)
    .bind(text)
    .bind(scope.connection_id)
    .fetch_optional(&mut **db)
    .await?;
    Ok(text_only.unwrap_or(false))
}
