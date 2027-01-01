//! Account-owned connection parameters. This surface is for runtimes, not API serialization.

use serde_json::Value;
use sqlx::{FromRow, PgConnection, types::Json};

use super::parameters::{self, GlobalParams, LocalParams};
use crate::core::crypto::Encryption;

pub(crate) use super::parameters::{MANAGEMENT_SCOPE, WORK_DELEGATION_SCOPE};
mod mail;
mod protocols;
pub(crate) use mail::{
    active_agent_mail_values, active_mail_agent, indexed_mail_account, mail_accounts,
    mail_values, managed_mail_account, personal_mail_account, scheduled_mail_account,
};
pub(crate) use protocols::{
    FILE_PROTOCOL_VALUES_SQL, ProtocolValues, browser_policy, carddav_stamp, carddav_values, file_diagnostic, file_share_values, file_share_values_many,
    lock_console_account, lock_file_account, lock_index_account, managed_mailboxes, routes_mail,
    personal_file_account, selected_console, values_for_external_accounts,
};

/// Presentation context only. Tool admission still resolves the account and checks grants.
pub(crate) async fn active_service_codes(
    db: &mut PgConnection,
    agent: i32,
) -> Result<Vec<String>, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT DISTINCT s.code FROM public.connections c
         JOIN public.services s ON s.id=c.service_id
         JOIN public.agents a ON a.id=c.agent_id AND a.deleted_at IS NULL
         WHERE c.agent_id=$1 AND c.active",
    )
    .bind(agent)
    .fetch_all(db)
    .await
}

/// Used only inside a live account lookup. The enclosing query supplies the
/// account (c), Service (s), owner checks and locks for its protocol.
pub(super) const VALUE_COLUMNS: &str = "s.connection_schema AS schema, s.global_params AS globals,
    COALESCE((SELECT jsonb_object_agg(p.param_name, p.param_value)
              FROM public.connection_params p WHERE p.connection_id=c.id), '{}') AS locals";

#[derive(FromRow)]
pub(crate) struct ConnectionValues {
    pub(crate) schema: Value,
    globals: Option<sqlx::types::Json<Option<GlobalParams>>>,
    locals: sqlx::types::Json<LocalParams>,
}

impl ConnectionValues {
    pub(super) fn configured(
        schema: Value,
        globals: Value,
        locals: LocalParams,
    ) -> Result<Self, sqlx::Error> {
        let globals = serde_json::from_value(globals)
            .map_err(|_| sqlx::Error::Protocol("Invalid global connection settings".into()))?;
        Ok(Self {
            schema,
            globals: Some(Json(globals)),
            locals: Json(locals),
        })
    }

    pub(crate) fn is_secret(&self, name: &str) -> bool {
        parameters::definition(&self.schema, name).is_some_and(parameters::is_password)
    }

    pub(crate) fn management_scope(&self) -> Option<&str> {
        self.locals
            .0
            .get(MANAGEMENT_SCOPE)
            .and_then(Option::as_deref)
    }

    pub(crate) fn effective_value(
        &self,
        name: &str,
        encryption: Option<&Encryption>,
    ) -> Result<Option<String>, &'static str> {
        if parameters::is_local_scope(name) {
            return Ok(None);
        }
        let Some(definition) = parameters::definition(&self.schema, name) else {
            // A stale EAV value must not become a credential through a dangling map.
            return Ok(None);
        };
        let global = self
            .globals
            .as_ref()
            .and_then(|values| values.0.as_ref())
            .and_then(|values| values.get(name));
        let local = self.locals.0.get(name).and_then(Option::as_deref);
        parameters::effective(local, global)
            .map(|value| parameters::reveal(definition, value, encryption))
            .transpose()
    }
}

/// A saved Mail account for an authorized human's connection editor. The
/// connection may be inactive so that it can be configured before activation.
/// The caller checks the web session and CONNECTION_EDIT in this transaction.
pub(crate) struct ManagedMailAccount {
    pub(crate) agent_id: i32,
    pub(crate) service_id: i32,
    pub(crate) code: String,
    pub(crate) multiple: bool,
    pub(crate) active: bool,
    pub(crate) protocol: Value,
    pub(crate) values: ConnectionValues,
}

/// Outer None means an inaccessible agent. An empty inner result means no
/// matching account or an ambiguous choice. Always lock the chosen account
/// again through managed_mail_account before using any settings.
pub(crate) async fn managed_mail_candidate(
    db: &mut PgConnection,
    agent: i32,
    owner: Option<i32>,
    account: Option<i32>,
) -> Result<Option<Option<i32>>, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT (SELECT CASE WHEN count(*)=1 THEN min(id) END FROM (
            SELECT c.id FROM public.connections c JOIN public.services s ON s.id=c.service_id
            WHERE c.agent_id=a.id AND c.active AND jsonb_typeof(s.mail_config)='object'
              AND ($3::int IS NULL OR c.id=$3) LIMIT 2
         ) AS candidates)
         FROM public.agents a WHERE a.id=$1 AND a.deleted_at IS NULL
            AND ($2::int IS NULL OR a.user_id=$2)",
    )
    .bind(agent)
    .bind(owner)
    .bind(account)
    .fetch_optional(db)
    .await
}

/// Navigation signal only. An absent owner is reserved for callers that
/// already checked global Agent management rights. No parameters are loaded.
pub(crate) async fn has_active_mail_account_for_owner(
    db: &mut PgConnection,
    owner: Option<i32>,
    viewer: i32,
) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT EXISTS (
            SELECT FROM public.connections c JOIN public.services s ON s.id=c.service_id
            WHERE c.active AND jsonb_typeof(s.mail_config)='object'
            AND (EXISTS (SELECT FROM public.agents a WHERE a.id=c.agent_id
                    AND ($1::int IS NULL OR a.user_id=$1) AND a.deleted_at IS NULL)
                 OR c.user_id=$2 OR EXISTS (
                    SELECT FROM connection_resource_shares r JOIN share_effective_access e USING(share_id)
                    JOIN users u ON u.id=c.user_id AND u.is_active
                    WHERE r.connection_id=c.id AND e.user_id=$2 AND r.resource_kind IN ('mail_folder','mail_message')))
        )",
    )
    .bind(owner)
    .bind(viewer)
    .fetch_one(db)
    .await
}

pub(crate) async fn values_for_active_account(
    db: &mut PgConnection,
    connection_id: i32,
    agent_id: i32,
    service_code: &str,
    native_calendar: bool,
    expected_calendar_config: Option<&Value>,
) -> Result<Option<ConnectionValues>, sqlx::Error> {
    account_values(
        db,
        connection_id,
        Some(agent_id),
        None,
        service_code,
        native_calendar,
        expected_calendar_config,
    )
    .await
}

pub(crate) async fn account_values(
    db: &mut PgConnection,
    connection_id: i32,
    agent_id: Option<i32>,
    user_id: Option<i32>,
    service_code: &str,
    native_calendar: bool,
    expected_calendar_config: Option<&Value>,
) -> Result<Option<ConnectionValues>, sqlx::Error> {
    sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT {VALUE_COLUMNS}
         FROM public.connections c JOIN public.services s ON s.id=c.service_id
         LEFT JOIN public.agents a ON a.id=c.agent_id AND a.deleted_at IS NULL
         WHERE c.id=$1 AND ((a.id=$2 AND $6::integer IS NULL) OR (c.user_id=$6 AND $2 IS NULL AND EXISTS (SELECT FROM users WHERE id=$6 AND is_active))) AND s.code=$3 AND c.active
           AND (s.code='calendar' AND NOT s.can_disable)=$4
           AND ($4 OR s.calendar_config IS NOT DISTINCT FROM $5::jsonb)",
    )))
    .bind(connection_id)
    .bind(agent_id)
    .bind(service_code)
    .bind(native_calendar)
    .bind(expected_calendar_config).bind(user_id)
    .fetch_optional(db)
    .await
}

/// A Console account is resolved by its stable key and current agent, never by
/// hostname, position in a list or parameters supplied by the requester.
pub(crate) async fn values_for_active_console(
    db: &mut PgConnection,
    connection_id: i32,
    agent_id: i32,
) -> Result<Option<ConnectionValues>, sqlx::Error> {
    console_values(db, connection_id, agent_id, true).await
}

pub(super) async fn console_values(
    db: &mut PgConnection,
    connection_id: i32,
    agent_id: i32,
    active_only: bool,
) -> Result<Option<ConnectionValues>, sqlx::Error> {
    sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT {VALUE_COLUMNS}
         FROM public.connections c JOIN public.services s ON s.id=c.service_id
         JOIN public.agents a ON a.id=c.agent_id AND a.deleted_at IS NULL
         WHERE c.id=$1 AND c.agent_id=$2 AND s.code='console' AND (NOT $3 OR c.active)",
    )))
    .bind(connection_id)
    .bind(agent_id)
    .bind(active_only)
    .fetch_optional(db)
    .await
}

/// Only seed missing integrated accounts. An administrator may have disabled
/// one or selected another account. Neither decision is a default.
pub(crate) async fn seed_optional_connections(
    db: &mut PgConnection,
    agent_ids: &[i32],
    services: &[&str],
    inactive: &[&str],
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO public.connections (service_id, agent_id, singleton_key, active)
         SELECT s.id, a.id, 0, NOT (s.code=ANY($3))
         FROM public.services s CROSS JOIN unnest($1::int[]) AS a(id)
         WHERE s.code=ANY($2)
           AND NOT EXISTS (SELECT FROM public.connections c
                           WHERE c.service_id=s.id AND c.agent_id=a.id)
         ORDER BY a.id,s.id
         ON CONFLICT (service_id, agent_id, singleton_key) DO NOTHING",
    )
    .bind(agent_ids)
    .bind(services)
    .bind(inactive)
    .execute(db)
    .await?;
    Ok(())
}

/// Preserve explicit channel settings before reactivating a disabled Chat
/// account. The caller has validated the mandatory Services as one set.
pub(crate) async fn ensure_system_connections(
    db: &mut PgConnection,
    services: &[i32],
    chat_id: i32,
    agent_ids: Option<&[i32]>,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO public.connection_params (connection_id,param_name,param_value)
         SELECT c.id,'chat.channel_enabled','false' FROM public.connections c
         JOIN public.agents a ON a.id=c.agent_id
         WHERE c.service_id=$1 AND c.singleton_key=0 AND NOT c.active AND a.deleted_at IS NULL
           AND ($2::int[] IS NULL OR a.id=ANY($2))
           AND NOT EXISTS (SELECT FROM public.connection_params p
                           WHERE p.connection_id=c.id AND p.param_name='chat.channel_enabled')
         ORDER BY c.id ON CONFLICT (connection_id,param_name) DO NOTHING",
    )
    .bind(chat_id)
    .bind(agent_ids)
    .execute(&mut *db)
    .await?;
    sqlx::query(
        "INSERT INTO public.connections (service_id, agent_id, singleton_key, active)
         SELECT s.id, a.id, 0, true FROM public.agents a CROSS JOIN unnest($1::int[]) AS s(id)
         WHERE a.deleted_at IS NULL AND ($2::int[] IS NULL OR a.id=ANY($2))
           AND NOT EXISTS (SELECT FROM public.connections active
                           WHERE active.service_id=s.id AND active.agent_id=a.id
                             AND active.singleton_key=0 AND active.active)
         ORDER BY a.id,s.id
         ON CONFLICT (service_id, agent_id, singleton_key) DO UPDATE SET active=
           (SELECT true FROM pg_catalog.pg_notify($3, json_build_array(connections.id,true)::text))
         WHERE NOT connections.active",
    )
    .bind(services)
    .bind(agent_ids)
    .bind(super::AVAILABILITY_CHANGED)
    .execute(db)
    .await?;
    Ok(())
}

/// Classify a target before choosing the tool-specific authorization path.
/// An inactive account still belongs to the same Service.
pub(crate) async fn lock_service_code(
    db: &mut PgConnection,
    connection: i32,
) -> Result<Option<String>, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT s.code FROM public.connections c JOIN public.services s ON s.id=c.service_id
         WHERE c.id=$1 FOR SHARE OF c,s",
    )
    .bind(connection)
    .fetch_optional(db)
    .await
}

/// Bind one active account after the caller has locked the agent's identity
/// and acquired the advisory lock for this Service. A rename also invalidates it.
pub(crate) async fn lock_active_account(
    db: &mut PgConnection,
    agent: i32,
    service: i32,
    code: &str,
) -> Result<Option<i32>, sqlx::Error> {
    let ids = sqlx::query_scalar(
        "SELECT c.id FROM public.connections c JOIN public.services s ON s.id=c.service_id
         WHERE c.agent_id=$1 AND c.service_id=$2 AND s.code=$3 AND c.active
         ORDER BY c.id LIMIT 2 FOR SHARE OF c,s",
    )
    .bind(agent)
    .bind(service)
    .bind(code)
    .fetch_all(db)
    .await?;
    Ok(match ids.as_slice() {
        [id] => Some(*id),
        _ => None,
    })
}

impl ConnectionValues {
    /// Canonical effective values for a stored Mail approval. Never sent to
    /// the provider or returned by a route. Unknown local settings fail closed.
    pub(crate) fn consent_parameters(&self, key: &Encryption) -> Option<Value> {
        let mut runtime = serde_json::Map::new();
        for name in self.schema["params"].as_object()?.keys() {
            if let Some(value) = self.effective_value(name, Some(key)).ok()? {
                if !value.is_empty() {
                    runtime.insert(name.clone(), Value::String(value));
                }
            }
        }
        for (name, value) in &self.locals.0 {
            if let Some(value) = value.as_ref().filter(|v| !v.is_empty()) {
                if parameters::is_local_scope(name) {
                    runtime.insert(name.clone(), Value::String(value.clone()));
                } else if parameters::definition(&self.schema, name).is_none() {
                    return None;
                }
            }
        }
        Some(Value::Object(runtime))
    }
}
