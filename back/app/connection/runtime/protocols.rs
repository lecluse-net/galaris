//! Live, transaction-local bindings. Protocols receive settings only for
//! the exact account chosen under their own resource and execution rights.

use super::{ConnectionValues, VALUE_COLUMNS};
use serde_json::Value;
use sqlx::{FromRow, PgConnection, Row};
use std::collections::BTreeMap;

#[derive(FromRow)]
pub(crate) struct ProtocolValues {
    pub(crate) config: Value,
    #[sqlx(flatten)]
    pub(crate) values: ConnectionValues,
}

/// Keep the Service locked for the authorized address book operation.
pub(crate) async fn carddav_values(
    db: &mut PgConnection,
    id: i32,
) -> Result<Option<ProtocolValues>, sqlx::Error> {
    sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT s.carddav_config AS config, {VALUE_COLUMNS}
         FROM public.connections c JOIN public.services s ON s.id=c.service_id
         WHERE c.id=$1 AND c.active AND jsonb_typeof(s.carddav_config)='object' FOR SHARE OF s"
    )))
    .bind(id)
    .fetch_optional(db)
    .await
}

/// Bind a delegated call to the original account without retaining its
/// credentials or making a provider request when a receipt is restored.
pub(crate) async fn carddav_stamp(
    db: &mut PgConnection,
    connection: i32,
    code: &str,
) -> Result<Option<Vec<u8>>, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT sha256(convert_to(jsonb_build_array(c.id,c.agent_id,c.user_id,s.id,s.code,
            s.carddav_config,s.connection_schema,s.global_params,
            (SELECT jsonb_object_agg(p.param_name,p.param_value)
             FROM public.connection_params p WHERE p.connection_id=c.id))::text,'UTF8'))
         FROM public.connections c JOIN public.services s ON s.id=c.service_id
         WHERE c.id=$1 AND c.active AND s.code=$2 AND jsonb_typeof(s.carddav_config)='object'
         FOR SHARE OF c,s",
    )
    .bind(connection)
    .bind(code)
    .fetch_optional(db)
    .await
}

/// File-share binding queries project settings from the exact aggregate
/// used in the provider stamp. Keep a missing aggregate NULL in that stamp.
pub(crate) const FILE_PROTOCOL_VALUES_SQL: &str =
    "s.file_share_config AS config,s.connection_schema AS schema,
     s.global_params AS globals,coalesce(params.snapshot,'{}') AS locals";

/// A personal file probe compares the stamp before and after the provider
/// request. Compute it from the exact same values used by the transport,
/// preserving SQL NULL in the legacy stamp when there are no local settings.
pub(crate) async fn personal_file_account(
    db: &mut PgConnection,
    id: i32,
) -> Result<Option<(String, Vec<u8>, ProtocolValues)>, sqlx::Error> {
    let Some(row) = sqlx::query(sqlx::AssertSqlSafe(format!(
        "SELECT s.code,{FILE_PROTOCOL_VALUES_SQL},
                sha256(convert_to(jsonb_build_array(s.file_share_config,s.global_params,
                    s.connection_schema,params.snapshot)::text,'UTF8')) AS stamp
         FROM public.connections c JOIN public.services s ON s.id=c.service_id
         CROSS JOIN LATERAL (
           SELECT jsonb_object_agg(param_name,param_value) AS snapshot
           FROM public.connection_params WHERE connection_id=c.id
         ) params
         WHERE c.id=$1 AND c.user_id IS NOT NULL AND c.active
           AND s.file_share_config->>'service' =ANY($2::text[]) FOR SHARE OF s"
    )))
    .bind(id)
    .bind(crate::modules::SHARED_FILES)
    .fetch_optional(db)
    .await?
    else {
        return Ok(None);
    };
    Ok(Some((
        row.try_get("code")?,
        row.try_get("stamp")?,
        ProtocolValues::from_row(&row)?,
    )))
}

/// The saved-account diagnostic may inspect inactive connections. Archive
/// status and stale credentials report a failed check for a supported
/// protocol without disclosing the settings of an archived agent.
pub(crate) async fn file_diagnostic(
    db: &mut PgConnection,
    id: i32,
) -> Result<Option<(Option<i32>, String, Option<ProtocolValues>)>, sqlx::Error> {
    let Some(row) = sqlx::query(sqlx::AssertSqlSafe(format!(
        "SELECT c.agent_id,s.code,account.*
         FROM public.connections c JOIN public.services s ON s.id=c.service_id
         LEFT JOIN LATERAL (
            SELECT s.file_share_config AS config,{VALUE_COLUMNS}
            WHERE c.user_id IS NOT NULL OR EXISTS(
                SELECT FROM public.agents a WHERE c.agent_id=a.id AND a.deleted_at IS NULL
            )
         ) account ON true
         WHERE c.id=$1 AND (s.file_share_config->>'service' =ANY($2::text[]) OR strpos(s.file_share_config->>'service', '.')>0)"
    )))
    .bind(id)
    .bind(crate::modules::SHARED_FILES)
    .fetch_optional(db)
    .await?
    else {
        return Ok(None);
    };
    Ok(Some((
        row.try_get("agent_id")?,
        row.try_get("code")?,
        ProtocolValues::from_row(&row).ok(),
    )))
}

pub(crate) async fn file_share_values(
    db: &mut PgConnection,
    agent: i32,
    connection: i32,
    code: &str,
) -> Result<Option<ProtocolValues>, sqlx::Error> {
    Ok(file_share_values_many(db, agent, &[(connection, code)])
        .await?
        .remove(&connection))
}

pub(crate) async fn file_share_values_many(
    db: &mut PgConnection,
    agent: i32,
    accounts: &[(i32, &str)],
) -> Result<BTreeMap<i32, ProtocolValues>, sqlx::Error> {
    if accounts.is_empty() {
        return Ok(BTreeMap::new());
    }
    let (ids, codes): (Vec<_>, Vec<_>) = accounts.iter().copied().unzip();
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "SELECT c.id, s.file_share_config AS config, {VALUE_COLUMNS}
         FROM unnest($1::int[],$2::text[]) AS requested(id,code)
         JOIN public.connections c ON c.id=requested.id
         JOIN public.services s ON s.id=c.service_id AND s.code=requested.code
         JOIN public.agents a ON a.id=c.agent_id AND a.deleted_at IS NULL
         WHERE c.active AND c.agent_id=$3
           AND s.file_share_config->>'service' =ANY($4::text[])"
    )))
    .bind(ids)
    .bind(codes)
    .bind(agent)
    .bind(crate::modules::FILE_PROTOCOLS)
    .fetch_all(db)
    .await?
    .iter()
    .map(|row| Ok((row.try_get("id")?, ProtocolValues::from_row(row)?)))
    .collect()
}

pub(crate) async fn lock_file_account(
    db: &mut PgConnection,
    agent: i32,
    connection: i32,
) -> Result<bool, sqlx::Error> {
    let account = sqlx::query(
        "SELECT c.id FROM public.connections c JOIN public.services s ON s.id=c.service_id
         WHERE c.id=$1 AND c.agent_id=$2 AND c.active FOR SHARE OF c,s",
    )
    .bind(connection)
    .bind(agent)
    .fetch_optional(&mut *db)
    .await?;
    if account.is_none() {
        return Ok(false);
    }
    lock_parameters(db, connection).await?;
    Ok(true)
}

pub(crate) async fn lock_index_account(
    db: &mut PgConnection,
    agent: i32,
    connection: i32,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "SELECT c.id FROM public.connections c JOIN public.services s ON s.id=c.service_id
         JOIN public.agents a ON a.id=c.agent_id WHERE c.id=$1 AND c.agent_id=$2
         FOR UPDATE OF c FOR SHARE OF s,a",
    )
    .bind(connection)
    .bind(agent)
    .execute(&mut *db)
    .await?;
    lock_parameters(db, connection).await
}

async fn lock_parameters(db: &mut PgConnection, connection: i32) -> Result<(), sqlx::Error> {
    sqlx::query("SELECT id FROM public.connection_params WHERE connection_id=$1 FOR SHARE")
        .bind(connection)
        .execute(db)
        .await?;
    Ok(())
}

/// File browsing can expose only a non-secret mailbox label. Credentials
/// and other account settings are resolved after the user picks a mailbox.
pub(crate) async fn managed_mailboxes(
    db: &mut PgConnection,
    code: &str,
    agent: i32,
    global: bool,
    user: i32,
) -> Result<Vec<(i32, bool, i32, String)>, sqlx::Error> {
    use crate::app::services::management_read::is_sealed_connection_value;

    let rows = sqlx::query_as::<_, (i32, bool, i32, String, Option<String>)>(
        "SELECT s.id, coalesce(s.file_share_config->>'service'<>'mail', false), c.id, s.label,
           CASE WHEN s.connection_schema->'params'->p.key->>'type'='string' THEN
               CASE WHEN s.global_params->p.key->>'forced'='true' THEN s.global_params->p.key->>'value'
                    ELSE coalesce(nullif(v.param_value,''),s.global_params->p.key->>'value') END END
         FROM public.connections c JOIN public.services s ON s.id=c.service_id
         JOIN public.agents a ON c.agent_id=a.id AND a.deleted_at IS NULL
         CROSS JOIN LATERAL (
           SELECT coalesce(s.mail_config#>>'{param_map,email_address}','email_address') AS key
         ) p
         LEFT JOIN public.connection_params v ON v.connection_id=c.id AND v.param_name=p.key
         WHERE s.code=$1 AND c.agent_id=$2 AND ($3 OR a.user_id=$4) AND c.active
           AND jsonb_typeof(s.mail_config)='object' ORDER BY c.id",
    )
    .bind(code)
    .bind(agent)
    .bind(global)
    .bind(user)
    .fetch_all(db)
    .await?;
    Ok(rows
        .into_iter()
        .map(|(service, mixed, id, label, address)| {
            let display = address
                .filter(|s| !is_sealed_connection_value(s))
                .unwrap_or(label);
            (service, mixed, id, display)
        })
        .collect())
}

pub(crate) async fn routes_mail(
    pool: &sqlx::PgPool,
    code: &str,
    agent: i32,
    prefixed: bool,
) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT EXISTS(SELECT FROM public.services s JOIN public.connections c ON s.id=c.service_id
         WHERE s.code=$1 AND c.agent_id=$2 AND c.active AND
           (s.file_share_config->>'service'='mail' OR (jsonb_typeof(s.mail_config)='object'
             AND (s.file_share_config->>'service' IS NULL OR $3))))",
    )
    .bind(code)
    .bind(agent)
    .bind(prefixed)
    .fetch_one(pool)
    .await
}

/// The MCP discovery scope was selected under account and Service locks.
/// Check each original binding as a tuple, never as independent allowlists.
pub(crate) async fn values_for_external_accounts(
    db: &mut PgConnection,
    agent: i32,
    accounts: &[(i32, &str, Option<&Value>)],
) -> Result<BTreeMap<i32, ConnectionValues>, sqlx::Error> {
    if accounts.is_empty() {
        return Ok(BTreeMap::new());
    }
    let mut ids = Vec::with_capacity(accounts.len());
    let mut codes = Vec::with_capacity(accounts.len());
    let mut calendars = Vec::with_capacity(accounts.len());
    for &(id, code, calendar) in accounts {
        ids.push(id);
        codes.push(code);
        // SQL NULL and JSON null have distinct binding semantics.
        calendars.push(calendar.map(Value::to_string));
    }
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "SELECT c.id, {VALUE_COLUMNS}
         FROM unnest($2::int[],$3::text[],$4::text[]) AS requested(id,code,calendar)
         JOIN public.connections c ON c.id=requested.id AND c.agent_id=$1 AND c.active
         JOIN public.agents a ON a.id=c.agent_id AND a.deleted_at IS NULL
         JOIN public.services s ON s.id=c.service_id AND s.code=requested.code
         WHERE NOT (s.code='calendar' AND NOT s.can_disable)
           AND s.calendar_config IS NOT DISTINCT FROM requested.calendar::jsonb"
    )))
    .bind(agent)
    .bind(ids)
    .bind(codes)
    .bind(calendars)
    .fetch_all(db)
    .await?
    .iter()
    .map(|row| Ok((row.try_get("id")?, ConnectionValues::from_row(row)?)))
    .collect()
}

/// A missing or ambiguous Console cannot bind a session. When locking, use
/// a fresh statement for parameters once previous account writers commit.
pub(crate) async fn selected_console(
    db: &mut PgConnection,
    agent: i32,
    lock: bool,
) -> Result<Option<(i32, i32, ConnectionValues)>, sqlx::Error> {
    let (values, locks) = if lock {
        ("", "FOR SHARE OF a,c,s")
    } else {
        (VALUE_COLUMNS, "")
    };
    let separator = if lock { "" } else { "," };
    let rows = sqlx::query(sqlx::AssertSqlSafe(format!(
        "SELECT c.id, a.user_id {separator} {values}
         FROM public.connections c JOIN public.services s ON s.id=c.service_id
         JOIN public.agents a ON a.id=c.agent_id AND a.deleted_at IS NULL
         WHERE c.agent_id=$1 AND c.active AND s.code='console'
         ORDER BY c.id LIMIT 2 {locks}"
    )))
    .bind(agent)
    .fetch_all(&mut *db)
    .await?;
    let [row] = rows.as_slice() else {
        return Ok(None);
    };
    let id = row.try_get("id")?;
    let owner = row.try_get("user_id")?;
    let values = if lock {
        super::values_for_active_console(db, id, agent).await?
    } else {
        Some(ConnectionValues::from_row(row)?)
    };
    Ok(values.map(|values| (id, owner, values)))
}

/// Deployment already holds the Service lock and needs an exclusive
/// account lock before comparing its credentials and current settings.
pub(crate) async fn lock_console_account(
    db: &mut PgConnection,
    id: i32,
    agent: i32,
    service: i32,
) -> Result<Option<ConnectionValues>, sqlx::Error> {
    let target = sqlx::query(
        "SELECT c.id FROM public.connections c JOIN public.agents a ON a.id=c.agent_id
         WHERE c.id=$1 AND c.agent_id=$2 AND c.service_id=$3 AND c.active AND a.deleted_at IS NULL
         FOR UPDATE OF c FOR SHARE OF a",
    )
    .bind(id)
    .bind(agent)
    .bind(service)
    .fetch_optional(&mut *db)
    .await?;
    if target.is_none() {
        return Ok(None);
    }
    super::values_for_active_console(db, id, agent).await
}

pub(crate) async fn browser_policy(
    db: &mut PgConnection,
    agent: i32,
) -> Result<Option<ConnectionValues>, sqlx::Error> {
    sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT {VALUE_COLUMNS}
         FROM public.connections c JOIN public.services s ON s.id=c.service_id
         WHERE c.agent_id=$1 AND c.active AND s.code='browser'
         ORDER BY c.id LIMIT 1 FOR SHARE OF c,s"
    )))
    .bind(agent)
    .fetch_optional(db)
    .await
}
