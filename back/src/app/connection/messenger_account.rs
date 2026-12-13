//! Effective settings of an exact Messenger account. Never serialized.

use std::collections::{BTreeMap, BTreeSet};

use serde_json::{Value, json};
use sqlx::{FromRow, PgConnection};

use super::runtime::ConnectionValues;
use crate::{
    app::services::management_read::connection_password_fields, core::params::crypto::Encryption,
};

pub(crate) fn matches_protocol(configured: &str, protocol: &str) -> bool {
    let value = configured
        .trim()
        .to_ascii_lowercase()
        .replace(['-', ' '], "_");
    let kind = value.strip_prefix("messenger.").unwrap_or(&value);
    match kind {
        "nextcloud" | "talk" => protocol == "nextcloud_talk",
        "wa" => protocol == "whatsapp",
        "onebot" => protocol == "one_bot",
        _ => kind == protocol,
    }
}

#[derive(FromRow)]
struct Binding {
    code: String,
    platform: String,
    param_map: Value,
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
    let binding: Option<Binding> = sqlx::query_as(
        "SELECT s.code,s.messenger_config->>'service' AS platform,
                COALESCE(s.messenger_config->'param_map','{}'::jsonb) AS param_map
         FROM public.connections c
         JOIN public.services s ON s.id=c.service_id
         JOIN public.agents a ON a.id=c.agent_id AND a.deleted_at IS NULL
         WHERE c.id=$1 AND c.service_id=$2 AND c.agent_id=$3 AND c.active
           AND jsonb_typeof(s.messenger_config->'service')='string'",
    )
    .bind(connection_id)
    .bind(service_id)
    .bind(agent_id)
    .fetch_optional(&mut *db)
    .await?;
    let Some(binding) = binding.filter(|binding| matches_protocol(&binding.platform, protocol))
    else {
        return Ok(None);
    };
    let Some(param_map) = binding.param_map.as_object() else {
        return Ok(None);
    };
    let mut references = BTreeMap::new();
    for &role in roles {
        let reference = match param_map.get(role) {
            Some(Value::String(reference)) if reference.is_empty() => None,
            Some(Value::String(reference)) => Some(reference.clone()),
            Some(_) => return Ok(None),
            None if matches!(role, "token" | "access_token") => None,
            // Legacy optional settings under ordinary names remain valid for
            // modern Services. Credentials must have an explicit mapping.
            None => Some(role.to_owned()),
        };
        if reference
            .as_deref()
            .is_some_and(|name| name.chars().count() > 100 || name.contains('\0'))
        {
            return Ok(None);
        }
        references.insert(role.to_owned(), reference);
    }
    let protected = connection_password_fields(db, &[service_id]).await?;
    let Some(protected) = protected.get(&service_id) else {
        return Ok(None);
    };
    if let Some(token_ref) = references.get("token").or_else(|| references.get("access_token"))
        && token_ref
            .as_ref()
            .is_none_or(|name| !protected.contains(name))
    {
        return Ok(None);
    }
    let names = references
        .values()
        .filter_map(Option::as_deref)
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect::<Vec<_>>();
    let values: Option<ConnectionValues> = sqlx::query_as(
        "SELECT jsonb_build_object('params', COALESCE((
                    SELECT jsonb_object_agg(name,definition)
                    FROM jsonb_each(COALESCE(NULLIF(s.connection_schema->'params','null'::jsonb),'{}'::jsonb)) definitions(name,definition)
                    WHERE name=ANY($4)), '{}'::jsonb)) AS schema,
                (SELECT jsonb_object_agg(name,entry)
                 FROM jsonb_each(COALESCE(NULLIF(s.global_params,'null'::jsonb),'{}'::jsonb)) settings(name,entry)
                 WHERE name=ANY($4)) AS globals,
                COALESCE((SELECT jsonb_object_agg(p.param_name,p.param_value)
                          FROM public.connection_params p
                          WHERE p.connection_id=c.id AND p.param_name=ANY($4)), '{}'::jsonb) AS locals
         FROM public.connections c
         JOIN public.services s ON s.id=c.service_id
         JOIN public.agents a ON a.id=c.agent_id AND a.deleted_at IS NULL
         WHERE c.id=$1 AND c.service_id=$2 AND c.agent_id=$3 AND c.active
           AND s.code=$5 AND s.messenger_config->>'service'=$6
           AND COALESCE(s.messenger_config->'param_map','{}'::jsonb)=$7",
    )
    .bind(connection_id).bind(service_id).bind(agent_id).bind(&names)
    .bind(&binding.code).bind(&binding.platform).bind(&binding.param_map)
    .fetch_optional(db).await.map_err(|error| {
        // A malformed persisted credential must not be echoed by a decoder.
        match error {
            sqlx::Error::Decode(_) | sqlx::Error::ColumnDecode { .. } =>
                sqlx::Error::Protocol("invalid Messenger account parameters".into()),
            other => other,
        }
    })?;
    let Some(mut values) = values else {
        return Ok(None);
    };
    for name in names {
        if protected.iter().any(|entry| entry == name) {
            values.schema["params"][name]["type"] = json!("password");
        }
    }
    Ok(Some(MessengerValues {
        service_code: binding.code,
        connection_id,
        service_id,
        agent_id,
        platform: binding.platform,
        references,
        values,
    }))
}

#[cfg(test)]
mod tests;
