//! Account-owned connection parameters. This surface is for runtimes, not API serialization.

use axum::http::HeaderMap;
use serde_json::Value;
use sqlx::{FromRow, PgConnection, Postgres, Transaction, types::Json};

use super::parameters::{self, GlobalParams, LocalParams};
use crate::{
    app::services::management_read::connection_configuration,
    core::{http::ApiError, params::crypto::Encryption, user::Actor},
};

pub(crate) use super::parameters::{MANAGEMENT_SCOPE, WORK_DELEGATION_SCOPE};

#[derive(FromRow)]
pub(crate) struct ConnectionValues {
    pub(crate) schema: Value,
    globals: Option<sqlx::types::Json<Option<GlobalParams>>>,
    locals: sqlx::types::Json<LocalParams>,
}

impl ConnectionValues {
    pub(super) fn diagnostic(
        settings: crate::app::services::management_read::ConnectionConfiguration,
        locals: LocalParams,
    ) -> Result<Self, ApiError> {
        let globals = serde_json::from_value(settings.globals).map_err(|_| ApiError::internal())?;
        Ok(Self {
            schema: settings.schema,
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
    pub(crate) active: bool,
    pub(crate) protocol: Value,
    pub(crate) values: ConnectionValues,
}

/// Navigation signal only. An absent owner is reserved for callers that
/// already checked global Agent management rights. No parameters are loaded.
pub(crate) async fn has_active_mail_account_for_owner(
    db: &mut PgConnection,
    owner: Option<i32>,
) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT EXISTS (
            SELECT FROM public.connections c JOIN public.services s ON s.id=c.service_id
            WHERE c.active AND s.mail_config IS NOT NULL AND s.mail_config <> 'null'::jsonb
            AND ($1::int IS NULL OR EXISTS (SELECT FROM public.agents a
                WHERE a.id=c.agent_id AND a.user_id=$1 AND a.deleted_at IS NULL))
        )",
    )
    .bind(owner)
    .fetch_one(db)
    .await
}

pub(crate) async fn managed_mail_account(
    tx: &mut Transaction<'_, Postgres>,
    id: i32,
    actor: &Actor,
    global: bool,
    headers: &HeaderMap,
) -> Result<Option<ManagedMailAccount>, ApiError> {
    let account = super::administration::lock_account(tx, id, None, actor, global, headers).await?;
    let settings = match connection_configuration(tx, account.service_id).await {
        Ok(Some(settings)) if settings.mail.is_object() => settings,
        // A malformed persisted protocol is not a usable Mail account.
        Ok(_) | Err(sqlx::Error::Protocol(_)) => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    let locals: Json<LocalParams> = sqlx::query_scalar(
        "SELECT COALESCE(jsonb_object_agg(param_name, param_value), '{}')
         FROM public.connection_params WHERE connection_id=$1",
    )
    .bind(account.id)
    .fetch_one(&mut **tx)
    .await?;
    let Ok(globals) = serde_json::from_value(settings.globals) else {
        return Ok(None);
    };
    Ok(Some(ManagedMailAccount {
        agent_id: account.agent_id,
        service_id: account.service_id,
        active: account.active,
        protocol: settings.mail,
        values: ConnectionValues {
            schema: settings.schema,
            globals: Some(Json(globals)),
            locals,
        },
    }))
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
    sqlx::query_as(
        "SELECT s.connection_schema AS schema, s.global_params AS globals,
                COALESCE((SELECT jsonb_object_agg(p.param_name, p.param_value)
                          FROM public.connection_params p WHERE p.connection_id=c.id), '{}') AS locals
         FROM public.connections c JOIN public.services s ON s.id=c.service_id
         LEFT JOIN public.agents a ON a.id=c.agent_id AND a.deleted_at IS NULL
         WHERE c.id=$1 AND ((a.id=$2 AND $6::integer IS NULL) OR (c.user_id=$6 AND $2 IS NULL AND EXISTS (SELECT FROM users WHERE id=$6 AND is_active))) AND s.code=$3 AND c.active
           AND (s.code='calendar' AND NOT s.can_disable)=$4
           AND ($4 OR s.calendar_config IS NOT DISTINCT FROM $5::jsonb)",
    )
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
    sqlx::query_as(
        "SELECT s.connection_schema AS schema, s.global_params AS globals,
                COALESCE((SELECT jsonb_object_agg(p.param_name, p.param_value)
                          FROM public.connection_params p WHERE p.connection_id=c.id), '{}') AS locals
         FROM public.connections c JOIN public.services s ON s.id=c.service_id
         JOIN public.agents a ON a.id=c.agent_id AND a.deleted_at IS NULL
         WHERE c.id=$1 AND c.agent_id=$2 AND s.code='console' AND (NOT $3 OR c.active)",
    )
    .bind(connection_id)
    .bind(agent_id)
    .bind(active_only)
    .fetch_optional(db)
    .await
}

/// Only seed missing integrated accounts. An administrator may have disabled
/// one or selected a different account. Neither decision is a default.
pub(crate) async fn seed_optional_connections(
    db: &mut PgConnection,
    agent_id: i32,
    services: &[&str],
    inactive: &[&str],
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO public.connections (service_id, agent_id, singleton_key, active)
         SELECT s.id, $1, 0, NOT (s.code=ANY($3))
         FROM public.services s
         WHERE s.code=ANY($2)
           AND NOT EXISTS (SELECT FROM public.connections c
                           WHERE c.service_id=s.id AND c.agent_id=$1)
         ORDER BY s.id
         ON CONFLICT (service_id, agent_id, singleton_key) DO NOTHING",
    )
    .bind(agent_id)
    .bind(services)
    .bind(inactive)
    .execute(db)
    .await?;
    Ok(())
}

/// Software-owned singleton, without changing connection identity or its parameters.
pub(crate) async fn ensure_system_connections(
    db: &mut PgConnection,
    service_id: i32,
    agent_id: Option<i32>,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO public.connections (service_id, agent_id, singleton_key, active)
         SELECT $1, a.id, 0, true FROM public.agents a
         WHERE a.deleted_at IS NULL AND ($2::integer IS NULL OR a.id=$2)
           AND NOT EXISTS (SELECT FROM public.connections active
                           WHERE active.service_id=$1 AND active.agent_id=a.id
                             AND active.singleton_key=0 AND active.active)
         ON CONFLICT (service_id, agent_id, singleton_key) DO UPDATE SET active=true
         WHERE NOT connections.active",
    )
    .bind(service_id)
    .bind(agent_id)
    .execute(db)
    .await?;
    Ok(())
}

/// A pre-existing disabled Chat account keeps its channel disabled when that
/// account becomes mandatory. Never overwrite an explicit channel setting.
pub(crate) async fn ensure_system_chat_connections(
    db: &mut PgConnection,
    service_id: i32,
    agent_id: Option<i32>,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO public.connection_params (connection_id,param_name,param_value)
         SELECT c.id,'chat.channel_enabled','false' FROM public.connections c
         JOIN public.agents a ON a.id=c.agent_id
         WHERE c.service_id=$1 AND c.singleton_key=0 AND NOT c.active AND a.deleted_at IS NULL
           AND ($2::integer IS NULL OR a.id=$2)
           AND NOT EXISTS (SELECT FROM public.connection_params p
                           WHERE p.connection_id=c.id AND p.param_name='chat.channel_enabled')
         ON CONFLICT (connection_id,param_name) DO NOTHING",
    )
    .bind(service_id)
    .bind(agent_id)
    .execute(&mut *db)
    .await?;
    ensure_system_connections(db, service_id, agent_id).await
}

/// Resolve a Console only when there is exactly one active account for the agent.
pub(crate) async fn select_console_account(
    db: &mut PgConnection,
    agent: i32,
    lock: bool,
) -> Result<Option<i32>, sqlx::Error> {
    let accounts: Vec<i32> = sqlx::query_scalar(if lock {
        "SELECT c.id FROM public.connections c JOIN public.services s ON s.id=c.service_id
         WHERE c.agent_id=$1 AND c.active AND s.code='console' ORDER BY c.id LIMIT 2 FOR SHARE OF c,s"
    } else {
        "SELECT c.id FROM public.connections c JOIN public.services s ON s.id=c.service_id
         WHERE c.agent_id=$1 AND c.active AND s.code='console' ORDER BY c.id LIMIT 2"
    }).bind(agent).fetch_all(db).await?;
    Ok(match accounts.as_slice() {
        [id] => Some(*id),
        _ => None,
    })
}

/// Inspect a peer's effective settings even if it is temporarily disabled.
pub(crate) async fn values_for_console_configuration(
    db: &mut PgConnection,
    connection: i32,
    agent: i32,
) -> Result<Option<ConnectionValues>, sqlx::Error> {
    console_values(db, connection, agent, false).await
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
