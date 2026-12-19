//! Local Connection administration, separate from runtime provider sessions.

use std::collections::BTreeMap;

use crate::app::services::management_read::{
    connection_configuration, connection_password_fields, is_sealed_connection_value,
};
use serde::Serialize;
use sqlx::{Error, PgConnection, Row, postgres::PgRow, query};

use super::parameters::{self, GlobalParam};

pub const READ_PRIVILEGES: &[&str] = &["CONNECTION_ACCESS", "CONNECTION_EDIT"];
pub const DEFAULT_LIMIT: i64 = 50;
pub const MAX_LIMIT: i64 = 500;

#[derive(Serialize)]
pub struct Metadata {
    pub id: i32,
    pub service_id: i32,
    pub agent_id: i32,
    pub active: bool,
    pub managed: bool,
}

fn metadata(row: PgRow) -> Result<Metadata, Error> {
    Ok(Metadata {
        id: row.try_get("id")?,
        service_id: row.try_get("service_id")?,
        agent_id: row.try_get("agent_id")?,
        active: row.try_get("active")?,
        managed: row.try_get("managed")?,
    })
}

pub struct Page {
    pub service_id: Option<i64>,
    pub agent_id: Option<i64>,
    pub active_only: bool,
    pub skip: i64,
    pub limit: i64,
}

/// The caller supplies the Agent dialogue port's current IDs for an overview;
/// the management-only list passes none. The join excludes archived agents
/// before pagination even for a global manager.
pub async fn page(
    db: &mut PgConnection,
    actor: i32,
    global: bool,
    dialogue: &[i32],
    page: Page,
) -> Result<Vec<Metadata>, Error> {
    query(
        "SELECT c.id, c.service_id, c.agent_id, c.active, (a.user_id=$1 OR $2) AS managed
         FROM public.connections c
         JOIN public.agents a ON a.id=c.agent_id AND a.deleted_at IS NULL
         WHERE (a.user_id=$1 OR $2 OR a.id=ANY($3))
           AND ($4::bigint IS NULL OR c.service_id=$4)
           AND ($5::bigint IS NULL OR c.agent_id=$5)
           AND (NOT $6 OR c.active)
         ORDER BY c.id OFFSET $7 LIMIT $8",
    )
    .bind(actor)
    .bind(global)
    .bind(dialogue)
    .bind(page.service_id)
    .bind(page.agent_id)
    .bind(page.active_only)
    .bind(page.skip)
    .bind(page.limit)
    .fetch_all(db)
    .await?
    .into_iter()
    .map(metadata)
    .collect()
}

/// Ask for settings of an exact managed account. Unlike the paginated
/// directory, the incumbent's exact-ID global management read is not a
/// catalogue of live agents; local management still requires a live Agent.
pub async fn managed_account(
    db: &mut PgConnection,
    id: i64,
    actor: i32,
    global: bool,
) -> Result<Option<Metadata>, Error> {
    query(
        "SELECT c.id, c.service_id, c.agent_id, c.active, true AS managed
         FROM public.connections c JOIN public.agents a ON a.id=c.agent_id
         WHERE c.id=$1::bigint AND ($3 OR (a.user_id=$2 AND a.deleted_at IS NULL))",
    )
    .bind(id)
    .bind(actor)
    .bind(global)
    .fetch_optional(db)
    .await?
    .map(metadata)
    .transpose()
}

/// Match an ordinary parameter within the human's management scope. A
/// connection remains discoverable while inactive, like the account editor.
/// Declared and historical secrets cannot be used as searchable aliases.
pub(super) async fn matching_agent_ids(
    db: &mut PgConnection,
    actor: i32,
    manage_all: bool,
    service_id: i32,
    name: &str,
    value: &str,
) -> Result<Vec<i32>, Error> {
    if is_sealed_connection_value(value) {
        return Ok(Vec::new());
    }
    let Some(configuration) = connection_configuration(db, service_id).await? else {
        return Ok(Vec::new());
    };
    let definition = parameters::definition(&configuration.schema, name);
    if definition.is_some_and(parameters::is_password) {
        return Ok(Vec::new());
    }
    let entry = if definition.is_some() && !parameters::is_local_scope(name) {
        configuration
            .globals
            .get(name)
            .filter(|entry| !entry.is_null())
            .map(|entry| serde_json::from_value::<GlobalParam>(entry.clone()))
            .transpose()
            .map_err(|_| Error::Protocol("invalid global connection parameter".into()))?
    } else {
        None
    };
    let global_matches = parameters::effective(None, entry.as_ref()) == Some(value);
    let forced = parameters::forced_global(entry.as_ref());
    if forced && !global_matches {
        return Ok(Vec::new());
    }
    sqlx::query_scalar(
        "SELECT c.agent_id
         FROM public.connections c
         JOIN public.agents a ON a.id=c.agent_id
         LEFT JOIN public.connection_params p ON p.connection_id=c.id AND p.param_name=$2
         WHERE c.service_id=$1 AND ($7 OR (a.deleted_at IS NULL AND a.user_id=$6))
           AND ($3 OR p.param_value=$4 OR ($5 AND NULLIF(p.param_value,'') IS NULL))
         ORDER BY c.id",
    )
    .bind(service_id)
    .bind(name)
    .bind(forced)
    .bind(value)
    .bind(global_matches)
    .bind(actor)
    .bind(manage_all)
    .fetch_all(db)
    .await
}

#[derive(Default, Serialize)]
pub struct LocalParameters {
    pub values: BTreeMap<String, Option<String>>,
    pub configured: Vec<String>,
}

/// Read a page's local settings, not the inherited Service values. The SQL
/// projection doesn't fetch declared password bytes and the remaining legacy
/// ciphertext is masked without decrypting. Dialogue-only rows are excluded
/// before any lookup of settings or declarations.
pub async fn local_parameters(
    db: &mut PgConnection,
    accounts: &[Metadata],
) -> Result<BTreeMap<i32, LocalParameters>, Error> {
    let ids = accounts
        .iter()
        .filter(|account| account.managed)
        .map(|account| account.id)
        .collect::<Vec<_>>();
    let services = accounts
        .iter()
        .filter(|account| account.managed)
        .map(|account| account.service_id)
        .collect::<Vec<_>>();
    projected_parameters(db, ids, services).await
}

pub(super) async fn projected_parameters(
    db: &mut PgConnection,
    ids: Vec<i32>,
    mut services: Vec<i32>,
) -> Result<BTreeMap<i32, LocalParameters>, Error> {
    if ids.is_empty() {
        return Ok(BTreeMap::new());
    }
    services.sort_unstable();
    services.dedup();
    let mut protected_services = Vec::new();
    let mut protected_names = Vec::new();
    let declarations = connection_password_fields(db, &services).await?;
    for service in services {
        let Some(names) = declarations.get(&service) else {
            return Err(Error::Protocol(
                "missing Connection Service parameter declaration".into(),
            ));
        };
        for name in names {
            protected_services.push(service);
            protected_names.push(name.clone());
        }
    }
    let rows = query(
        "SELECT param.connection_id, param.param_name, secret.service_id IS NOT NULL AS declared_secret,
           CASE WHEN secret.service_id IS NULL THEN param.param_value END AS public_value,
           coalesce(param.param_value<>'', false) AS configured
         FROM public.connection_params param
         JOIN public.connections c ON c.id=param.connection_id
         LEFT JOIN unnest($2::int[], $3::text[]) secret(service_id, name)
           ON secret.service_id=c.service_id AND secret.name=param.param_name
         WHERE param.connection_id=ANY($1)",
    ).bind(ids).bind(protected_services).bind(protected_names).fetch_all(db).await?;
    let mut projected = BTreeMap::<i32, LocalParameters>::new();
    for row in rows {
        let values = projected.entry(row.try_get("connection_id")?).or_default();
        let name: String = row.try_get("param_name")?;
        let value: Option<String> = row.try_get("public_value")?;
        let declared_secret: bool = row.try_get("declared_secret")?;
        let secret = declared_secret || value.as_deref().is_some_and(is_sealed_connection_value);
        if secret && row.try_get::<bool, _>("configured")? {
            values.configured.push(name.clone());
        }
        values
            .values
            .insert(name, if secret { None } else { value });
    }
    for parameters in projected.values_mut() {
        parameters.configured.sort();
    }
    Ok(projected)
}
