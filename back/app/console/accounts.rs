//! Console account projections. Only the global navigation hint is shared.
use futures_util::TryStreamExt;
use sha2::{Digest, Sha256};
use sqlx::{PgConnection, PgPool, Postgres, Transaction};
use uuid::Uuid;

use super::{native, sftp::ConsoleCredentials, transport};
use crate::{
    app::connection::runtime::ConnectionValues,
    core::{params::crypto::Encryption, store::Store},
};

static EMBEDDED: Store<(), bool> = Store::new(
    &["connection_params", "connections", "services", "agents"],
    1,
    1,
    |_, _| size_of::<bool>(),
);

/// Navigation only. Administration and SSH always authorize the actual account.
pub(super) async fn embedded_in_use(pool: &PgPool) -> Result<bool, sqlx::Error> {
    let active = EMBEDDED
        .get_or_try_init(pool, (), || async {
            sqlx::query_scalar(
                "SELECT EXISTS(SELECT FROM public.connection_params p
              JOIN public.connections c ON c.id=p.connection_id AND c.active
              JOIN public.services s ON s.id=c.service_id AND s.code='console'
              JOIN public.agents a ON a.id=c.agent_id AND a.deleted_at IS NULL
              WHERE p.param_name='host' AND p.param_value='ssh-executor'
                AND a.agent_driver IN ('internal','claude_embedded'))",
            )
            .fetch_one(pool)
            .await
        })
        .await?;
    Ok(*active)
}

/// Preserve the serialization used by existing Work receipts. The caller has
/// already locked and authorized this account in the same transaction.
pub(crate) async fn account_binding(
    db: &mut PgConnection,
    agent: i32,
    service: i32,
    connection: i32,
) -> Result<Option<[u8; 32]>, sqlx::Error> {
    let snapshot: Option<String> = sqlx::query_scalar(
        "SELECT jsonb_build_array(c.agent_id,s.id,c.id,s.connection_schema,s.global_params,
            (SELECT jsonb_object_agg(p.param_name,p.param_value) FROM public.connection_params p
             WHERE p.connection_id=c.id),
            (SELECT jsonb_build_array(k.id,k.connection_scope,k.encrypted_signing_key)
             FROM public.console_exec_credentials k WHERE k.connection_id=c.id AND k.phase='active'))::text
         FROM public.connections c JOIN public.services s ON s.id=c.service_id
         WHERE c.agent_id=$1 AND c.id=$2 AND s.id=$3 AND c.active AND s.code='console'",
    )
    .bind(agent)
    .bind(connection)
    .bind(service)
    .fetch_optional(db)
    .await?;
    Ok(snapshot.map(|value| Sha256::digest(value.as_bytes()).into()))
}

/// CLI enumeration retains only IDs. Each target and its parameters are
/// checked again under the deployment locks before any side effect.
#[derive(sqlx::FromRow)]
pub(crate) struct ReleaseTarget {
    pub(crate) id: i32,
    pub(crate) agent: i32,
    pub(super) service: i32,
    pub(crate) active: Option<Uuid>,
}

pub(crate) async fn release_targets(pool: &PgPool) -> Result<Vec<ReleaseTarget>, sqlx::Error> {
    sqlx::query_as::<_, ReleaseTarget>(
        "SELECT c.id,c.agent_id AS agent,c.service_id AS service,k.id AS active
        FROM public.connections c JOIN public.services s ON s.id=c.service_id
        JOIN public.agents a ON a.id=c.agent_id AND a.deleted_at IS NULL
        LEFT JOIN public.console_exec_credentials k ON k.connection_id=c.id AND k.phase='active'
        WHERE s.code='console' AND c.active ORDER BY c.id",
    )
    .fetch_all(pool)
    .await
}

#[derive(sqlx::FromRow)]
struct Peer {
    id: i32,
    connection_scope: Option<String>,
    #[sqlx(flatten)]
    values: ConnectionValues,
}

/// The caller holds the Console Service configuration lock. Stream each peer
/// once and discard its values immediately, including for inactive accounts.
pub(super) async fn shares_legacy_helper(
    tx: &mut Transaction<'_, Postgres>,
    selected: i32,
    ssh: &ConsoleCredentials,
    encryption: Option<&Encryption>,
) -> Result<bool, sqlx::Error> {
    let mut peers = sqlx::query_as::<_, Peer>(
        "SELECT c.id,k.connection_scope,s.connection_schema AS schema,s.global_params AS globals,
                COALESCE((SELECT jsonb_object_agg(p.param_name,p.param_value)
                          FROM public.connection_params p WHERE p.connection_id=c.id),'{}') AS locals
         FROM public.connections c JOIN public.services s ON s.id=c.service_id
         JOIN public.agents a ON a.id=c.agent_id AND a.deleted_at IS NULL
         LEFT JOIN public.console_exec_credentials k ON k.connection_id=c.id AND k.phase='active'
         WHERE s.code='console' AND c.id<>$1 ORDER BY c.id",
    )
    .bind(selected)
    .fetch(&mut **tx);
    while let Some(Peer {
        id,
        connection_scope,
        values,
    }) = peers.try_next().await?
    {
        let value = |name| values.effective_value(name, encryption).ok().flatten();
        let matches_host = value("host").is_some_and(|host| {
            host.trim()
                .trim_end_matches('.')
                .eq_ignore_ascii_case(ssh.host.trim_end_matches('.'))
        }) || value("known_host_key")
            .is_some_and(|pin| pin.trim() == ssh.known_host_key);
        let port = value("port")
            .and_then(|port| port.trim().parse::<f64>().ok())
            .unwrap_or(22.0) as u16;
        if !matches_host
            || port != ssh.port
            || value("username").is_none_or(|name| name.trim() != ssh.username)
        {
            continue;
        }
        let signed = connection_scope.is_some_and(|scope| {
            transport::credentials(&values, encryption)
                .is_ok_and(|other| native::scope(id, &other) == scope)
        });
        if !signed {
            return Ok(true);
        }
    }
    Ok(false)
}
