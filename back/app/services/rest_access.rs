//! REST activity for an admitted Process. The caller locks the activity and
//! records dispatch in the same transaction as account resolution. Only a
//! committed dispatch may consume the prepared request, exactly once.
use super::{catalog_validation, configuration_fields};
use crate::{app::{connection::runtime::ConnectionValues, rest::{self, Error, Prepared}}, core::crypto::Encryption};
use serde_json::Value;
use sqlx::{Postgres, Transaction};
use std::collections::{BTreeMap, BTreeSet};

#[cfg(test)]
#[path = "tests/rest_access.rs"]
mod tests;

pub(crate) async fn prepare(
    tx: &mut Transaction<'_, Postgres>,
    encryption: Option<&Encryption>,
    agent: i32,
    service_code: &str,
    request: &Value,
) -> Result<Prepared, Error> {
    resolve(tx, encryption, agent, service_code, None, request)
        .await
        .map(|(_, _, prepared)| prepared)
}

/// Bind approval to the same locked account that supplied the request.
pub(crate) async fn versioned(
    tx: &mut Transaction<'_, Postgres>,
    key: &Encryption,
    agent: i32,
    service_code: &str,
    request: &Value,
) -> Result<(String, Prepared), Error> {
    let (service, connection, prepared) =
        resolve(tx, Some(key), agent, service_code, None, request).await?;
    let version = super::service_reads::locked_account_version(tx, service, connection, key)
        .await
        .map_err(Error::Storage)?;
    Ok((version, prepared))
}

async fn account(
    tx: &mut Transaction<'_, Postgres>,
    agent: i32,
    service_code: &str,
    selected: Option<i32>,
) -> Result<(i32, i32, Value), Error> {
    // Process uses an exact service_code and no account selector. Refuse an
    // ambiguous match, even if only one account has complete credentials.
    let rows: Vec<(i32, i32, Option<Value>)> = sqlx::query_as(
        "SELECT s.id,c.id,s.rest_config FROM public.services s
         JOIN public.connections c ON c.service_id=s.id AND c.active
         JOIN public.agents a ON a.id=c.agent_id AND a.deleted_at IS NULL
         WHERE s.code=$1 AND c.agent_id=$2 AND ($3::integer IS NULL OR c.id=$3) ORDER BY c.id LIMIT 2
         FOR SHARE OF s,c,a",
    )
    .bind(service_code)
    .bind(agent)
    .bind(selected)
    .fetch_all(&mut **tx)
    .await
    .map_err(Error::Storage)?;
    let [(service, connection, config)] = rows.as_slice() else {
        return Err(Error::Denied);
    };
    Ok((
        *service,
        *connection,
        config.clone().ok_or(Error::Rejected)?,
    ))
}

/// Bind downstream accounts before the values for their requests exist.
pub(crate) async fn account_version(
    tx: &mut Transaction<'_, Postgres>,
    key: &Encryption,
    agent: i32,
    service_code: &str,
) -> Result<String, Error> {
    let (service, connection, config) = account(tx, agent, service_code, None).await?;
    configuration_fields::rest(&config).map_err(|_| Error::Rejected)?;
    super::service_reads::locked_account_version(tx, service, connection, key)
        .await
        .map_err(Error::Storage)
}

pub(crate) async fn resolve(
    tx: &mut Transaction<'_, Postgres>,
    encryption: Option<&Encryption>,
    agent: i32,
    service_code: &str,
    selected: Option<i32>,
    request: &Value,
) -> Result<(i32, i32, Prepared), Error> {
    let (service, connection, config) = account(tx, agent, service_code, selected).await?;
    let config = &config;
    let references =
        catalog_validation::rest_parameter_references(config).map_err(|_| Error::Rejected)?;
    let config = configuration_fields::rest(config).map_err(|_| Error::Rejected)?;
    let account: ConnectionValues = sqlx::query_as(
        "SELECT s.connection_schema AS schema,s.global_params AS globals,
         coalesce((SELECT jsonb_object_agg(p.param_name,p.param_value)
          FROM (SELECT param_name,param_value FROM public.connection_params
                WHERE connection_id=c.id ORDER BY param_name FOR SHARE) p),'{}'::jsonb) AS locals
         FROM public.connections c JOIN public.services s ON s.id=c.service_id
         WHERE c.id=$1 AND c.agent_id=$2 AND s.code=$3 AND c.active",
    )
    .bind(connection)
    .bind(agent)
    .bind(service_code)
    .fetch_one(&mut **tx)
    .await
    .map_err(Error::Storage)?;
    let mut params = BTreeMap::new();
    let mut secrets = BTreeSet::new();
    for name in account.schema["params"]
        .as_object()
        .into_iter()
        .flat_map(|o| o.keys())
    {
        let secret = account.is_secret(name);
        if !secret && !references.contains(name) {
            continue;
        }
        if let Some(value) = account
            .effective_value(name, encryption)
            .map_err(|_| Error::Rejected)?
            .filter(|s| !s.is_empty())
        {
            if secret {
                secrets.insert(value.clone());
            }
            params.insert(name.clone(), value);
        }
    }
    if !references.iter().all(|key| params.contains_key(key)) {
        return Err(Error::Rejected);
    }
    let prepared = rest::build(&config, &params, secrets, request).ok_or(Error::Rejected)?;
    Ok((service, connection, prepared))
}

#[path = "rest_access/process_requests.rs"]
mod process_requests;
pub(crate) use process_requests::subscribe;

pub(crate) async fn uploads(
    tx: &mut Transaction<'_, Postgres>,
    agent: i32,
    manager: i32,
    request: &mut Value,
) -> Result<Option<((i32, i32), rest::uploads::Uploads)>, crate::app::inference::contracts::InferenceError> {
    use crate::app::{services::providers::file_share, inference::contracts::InferenceError};
    const INVALID: InferenceError =
        InferenceError::InvalidRequest("Choose a single REST body and supply readable file URIs.");
    let Some((mut uploads, files)) = rest::uploads::parse(request).map_err(|_| INVALID)? else {
        return Ok(None);
    };
    let access = super::native_capabilities::documentation_accounts(tx, agent, "file_read").await?;
    for part in files {
        let source = file_share::open_export(tx, agent, manager, &part.uri).await?;
        uploads.push(part, rest::uploads::Source {
            file: source.file,
            name: source.name,
            media_type: source.media_type,
            size: source.size,
            sha256: source.sha256,
        }).map_err(|_| INVALID)?;
    }
    Ok(Some((access.primary, uploads)))
}
