//! Effective settings of an exact Messenger account. Never serialized.

use std::collections::BTreeMap;

use serde_json::{Value, json};
use sqlx::{FromRow, PgConnection, Row};

use super::runtime::ConnectionValues;
use crate::{
    app::services::management_read::{CONNECTION_COLUMNS, effective_parameter_schema},
    core::crypto::Encryption,
};

pub(crate) fn matches_protocol(configured: &str, protocol: &str) -> bool {
    let value = configured
        .trim()
        .to_ascii_lowercase()
        .replace(['-', ' '], "_");
    let kind = value.strip_prefix("messenger.").unwrap_or(&value);
    match kind {
        alias if crate::modules::ROOM_ALIASES.contains(&alias) => Some(protocol) == crate::modules::ROOM_PROTOCOL,
        "wa" => protocol == "whatsapp",
        "onebot" => protocol == "one_bot",
        _ => kind == protocol,
    }
}

/// Legacy author matching includes inactive and archived agent accounts.
/// The caller checks the public identity mapping in this same snapshot and
/// rejects ambiguous matches before filtering the resulting agent IDs.
pub(crate) async fn author_values(
    db: &mut PgConnection,
    services: &[i32],
    names: &[String],
) -> Result<Vec<(i32, i32, Option<String>)>, sqlx::Error> {
    if services.len() != names.len() {
        return Err(sqlx::Error::Protocol("Incomplete Messenger identity mapping".into()));
    }
    if services.is_empty() {
        return Ok(Vec::new());
    }
    sqlx::query_as(
        "SELECT c.service_id,c.agent_id,p.param_value
         FROM unnest($1::int[],$2::text[]) pairs(service,name)
         JOIN public.connections c ON c.service_id=pairs.service AND c.agent_id IS NOT NULL
         LEFT JOIN public.connection_params p ON p.connection_id=c.id AND p.param_name=pairs.name",
    )
    .bind(services)
    .bind(names)
    .fetch_all(db)
    .await
}

/// Server-side credential carrier. A bridge may reveal its requested fields
/// for a transport operation, but cannot serialize or print this object.
pub(crate) struct MessengerValues {
    pub(crate) service_code: String,
    connection_id: i32,
    service_id: i32,
    agent_id: i32,
    platform: String,
    references: BTreeMap<String, Option<String>>,
    values: ConnectionValues,
}

impl MessengerValues {
    pub(crate) fn value(
        &self,
        role: &str,
        key: Option<&Encryption>,
    ) -> Result<Option<String>, &'static str> {
        let Some(reference) = self.references.get(role).and_then(Option::as_deref) else {
            return Ok(None);
        };
        self.values.effective_value(reference, key)
    }

    /// Opaque runtime proof for comparison after a network wait. Include both
    /// role bindings and their effective values, but not unrelated settings.
    pub(crate) fn fingerprint(&self, key: &Encryption) -> Result<[u8; 32], &'static str> {
        fn part(output: &mut Vec<u8>, value: Option<&str>) {
            match value {
                Some(value) => {
                    output.push(1);
                    output.extend((value.len() as u64).to_be_bytes());
                    output.extend(value.as_bytes());
                }
                None => output.push(0),
            }
        }
        let mut input = Vec::new();
        for id in [self.connection_id, self.service_id, self.agent_id] {
            input.extend(id.to_be_bytes());
        }
        part(&mut input, Some(&self.service_code));
        part(&mut input, Some(&self.platform));
        for (role, reference) in &self.references {
            part(&mut input, Some(role));
            part(&mut input, reference.as_deref());
            part(&mut input, self.value(role, Some(key))?.as_deref());
        }
        Ok(key.authenticate(b"galaris-messenger-account-v1:", &input))
    }
}

/// Read only the requested protocol settings of a bound active account.
///
/// The caller checks and locks Messenger channel/connection authority on this
/// transaction before calling this port. In the ACK transaction that lock
/// must be held until the canonical journal and cursor have committed.
pub(crate) async fn messenger_values_in(
    db: &mut PgConnection,
    connection_id: i32,
    service_id: i32,
    agent_id: i32,
    protocol: &str,
    roles: &[&str],
) -> Result<Option<MessengerValues>, sqlx::Error> {
    Ok(messenger_values_many_in(
        db,
        &[(connection_id, service_id, agent_id)],
        protocol,
        roles,
    )
    .await?
    .remove(&connection_id))
}

/// Take one live snapshot for a set of already authorized
/// (connection, Service, agent) tuples. Resolve only the requested roles.
/// Missing token mappings never fall back to a parameter called "token".
pub(crate) async fn messenger_values_many_in(
    db: &mut PgConnection,
    accounts: &[(i32, i32, i32)],
    protocol: &str,
    roles: &[&str],
) -> Result<BTreeMap<i32, MessengerValues>, sqlx::Error> {
    let mut result = BTreeMap::new();
    if accounts.is_empty() {
        return Ok(result);
    }
    let mut ids = Vec::with_capacity(accounts.len());
    let mut services = Vec::with_capacity(accounts.len());
    let mut agents = Vec::with_capacity(accounts.len());
    for &(id, service, agent) in accounts {
        ids.push(id);
        services.push(service);
        agents.push(agent);
    }
    let rows = sqlx::query(sqlx::AssertSqlSafe(format!(
        "SELECT c.id,c.service_id,c.agent_id,{CONNECTION_COLUMNS},
                s.messenger_config->>'service' AS platform,picked.*
         FROM unnest($1::int[],$2::int[],$3::int[]) r(account,service,agent)
         JOIN public.connections c ON c.id=r.account AND c.service_id=r.service
             AND c.agent_id=r.agent AND c.active
         JOIN public.services s ON s.id=c.service_id
         CROSS JOIN LATERAL (
            SELECT coalesce(jsonb_object_agg(role,binding),'{{}}') AS bindings,
                   jsonb_build_object('params',coalesce(
                     jsonb_object_agg(name,s.connection_schema->'params'->name)
                     FILTER (WHERE s.connection_schema->'params' ? name),'{{}}')) AS schema,
                   jsonb_object_agg(name,s.global_params->name)
                     FILTER (WHERE s.global_params ? name) AS globals,
                   coalesce(jsonb_object_agg(name,p.param_value)
                     FILTER (WHERE p.id IS NOT NULL),'{{}}') AS locals
            FROM unnest($4::text[]) requested(role)
            CROSS JOIN LATERAL (
                SELECT coalesce(s.messenger_config->'param_map'->role,
                    to_jsonb(CASE WHEN role IN ('token','access_token') THEN '' ELSE role END)) AS binding
            ) mapped
            CROSS JOIN LATERAL (SELECT nullif(binding #>> '{{}}','') AS name) parameter
            LEFT JOIN public.connection_params p ON p.connection_id=c.id AND p.param_name=name
         ) picked
         WHERE EXISTS(SELECT FROM public.agents a WHERE a.id=c.agent_id AND a.deleted_at IS NULL)
           AND jsonb_typeof(s.messenger_config->'service')='string'
           AND jsonb_typeof(coalesce(s.messenger_config->'param_map','{{}}'::jsonb))='object'"
    )))
    .bind(ids)
    .bind(services)
    .bind(agents)
    .bind(roles)
    .fetch_all(db)
    .await?;
    for row in rows {
        let platform: String = row.try_get("platform")?;
        if !matches_protocol(&platform, protocol) {
            continue;
        }
        let bindings: Value = row.try_get("bindings")?;
        let Some(references) = references(&bindings) else {
            continue;
        };
        let effective = effective_parameter_schema(&row)?;
        let protected = |name: &str| effective["params"][name]["type"] == "password";
        if let Some(token_ref) = references.get("token").or_else(|| references.get("access_token"))
            && token_ref.as_deref().is_none_or(|name| !protected(name))
        {
            continue;
        }
        let mut values = ConnectionValues::from_row(&row).map_err(|error| {
            // A malformed persisted credential must not be echoed by a decoder.
            match error {
                sqlx::Error::Decode(_) | sqlx::Error::ColumnDecode { .. } =>
                    sqlx::Error::Protocol("invalid Messenger account parameters".into()),
                other => other,
            }
        })?;
        for name in references.values().filter_map(Option::as_deref) {
            if protected(name) {
                values.schema["params"][name]["type"] = json!("password");
            }
        }
        let connection_id = row.try_get("id")?;
        result.insert(connection_id, MessengerValues {
            service_code: row.try_get("code")?,
            connection_id,
            service_id: row.try_get("service_id")?,
            agent_id: row.try_get("agent_id")?,
            platform,
            references,
            values,
        });
    }
    Ok(result)
}

fn references(bindings: &Value) -> Option<BTreeMap<String, Option<String>>> {
    let mut references = BTreeMap::new();
    for (role, binding) in bindings.as_object()? {
        let name = binding.as_str()?;
        if name.chars().count() > 100 || name.contains('\0') {
            return None;
        }
        references.insert(role.clone(), (!name.is_empty()).then(|| name.to_owned()));
    }
    Some(references)
}

#[cfg(test)]
#[path = "tests/messenger_account/mod.rs"]
mod tests;
