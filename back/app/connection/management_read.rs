//! Local Connection administration, separate from runtime provider sessions.

use std::collections::BTreeMap;

use crate::app::services::management_read::{
    ConnectionConfiguration, connection_configuration, connection_password_fields,
    is_sealed_connection_value, messenger_configurations,
};
use serde::Serialize;
use serde_json::Value;
use sqlx::{Error, PgConnection, Row, postgres::PgRow, query};

use super::parameters::{self, GlobalParam};

pub const READ_PRIVILEGES: &[&str] = &["CONNECTION_ACCESS", "CONNECTION_EDIT"];
pub const DEFAULT_LIMIT: i64 = 50;
pub const MAX_LIMIT: i64 = 500;

#[derive(Clone, Serialize)]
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
    db: impl sqlx::PgExecutor<'_>,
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

#[derive(Serialize, sqlx::FromRow)]
pub(super) struct PermissionOption {
    id: i32,
    service_id: i32,
    agent_id: i32,
    active: bool,
    service_code: String,
    service_label: String,
    service_can_disable: bool,
    #[sqlx(skip)]
    service_can_edit: bool,
    service_icon: Option<Value>,
}

/// Permission selection excludes inactive accounts before pagination, even
/// for a global manager. It never needs a Service's configuration or globals.
pub(super) async fn permission_options(
    pool: &sqlx::PgPool,
    actor: i32,
    global: bool,
    page: Page,
) -> Result<Vec<PermissionOption>, Error> {
    let mut options = sqlx::query_as::<_, PermissionOption>(
        "SELECT c.id,c.service_id,c.agent_id,c.active,s.code AS service_code,
           s.label AS service_label,s.can_disable AS service_can_disable,s.icon AS service_icon
         FROM public.connections c
         JOIN public.agents a ON a.id=c.agent_id AND a.deleted_at IS NULL
         JOIN public.services s ON s.id=c.service_id
         WHERE c.active AND ($1 OR a.user_id=$2) ORDER BY c.id OFFSET $3 LIMIT $4",
    )
    .bind(global)
    .bind(actor)
    .bind(page.skip)
    .bind(page.limit)
    .fetch_all(pool)
    .await?;
    for option in &mut options {
        option.service_can_edit = crate::app::services::management_read::can_edit_service(
            &option.service_code,
            option.service_can_disable,
        );
    }
    Ok(options)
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
    Ok(observed_account(db, id, actor, global)
        .await?
        .filter(|account| account.managed))
}

/// A dialogue reader must still prove that role with the Agent domain
/// before seeing an unmanaged identity. No settings belong to this projection.
pub(super) async fn observed_account(
    db: &mut PgConnection,
    id: i64,
    actor: i32,
    global: bool,
) -> Result<Option<Metadata>, Error> {
    query(
        "SELECT c.id, c.service_id, c.agent_id, c.active,
                ($3 OR (a.user_id=$2 AND a.deleted_at IS NULL)) AS managed
         FROM public.connections c JOIN public.agents a ON a.id=c.agent_id
         WHERE c.id=$1::bigint",
    )
    .bind(id)
    .bind(actor)
    .bind(global)
    .fetch_optional(db)
    .await?
    .map(metadata)
    .transpose()
}

fn matching_defaults(
    configuration: &ConnectionConfiguration,
    name: &str,
    value: &str,
) -> Result<Option<(bool, bool)>, Error> {
    let definition = parameters::definition(&configuration.schema, name);
    if definition.is_some_and(parameters::is_password) {
        return Ok(None);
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
    Ok((!forced || global_matches).then_some((forced, global_matches)))
}

/// Replaying a journal page must consider all agents, even archived ones,
/// and inactive accounts. Only a single distinct owner establishes identity.
pub(crate) async fn messenger_agent_senders(
    db: &mut PgConnection,
    senders: &[(i32, &str, &str)],
) -> Result<Vec<bool>, Error> {
    let mut matched = vec![false; senders.len()];
    let mut services = senders.iter()
        .filter(|(_, _, sender)| !is_sealed_connection_value(sender))
        .map(|&(service, _, _)| service)
        .collect::<Vec<_>>();
    if services.is_empty() {
        return Ok(matched);
    }
    services.sort_unstable();
    services.dedup();
    let configurations = messenger_configurations(db, &services).await?;
    services.clear();
    let mut positions = Vec::new();
    let mut names = Vec::new();
    let mut values = Vec::new();
    let mut forced = Vec::new();
    let mut defaults = Vec::new();
    for (index, &(service, name, value)) in senders.iter().enumerate() {
        let Some((_, configuration)) = configurations.get(&service) else {
            continue;
        };
        if is_sealed_connection_value(value) {
            continue;
        }
        let Some((imposed, inherited)) = matching_defaults(configuration, name, value)? else {
            continue;
        };
        positions.push(index);
        services.push(service);
        names.push(name);
        values.push(value);
        forced.push(imposed);
        defaults.push(inherited);
    }
    if positions.is_empty() {
        return Ok(matched);
    }
    let unique = sqlx::query_scalar::<_, i64>(
        "SELECT r.n FROM unnest($1::int[],$2::text[],$3::text[],$4::bool[],$5::bool[])
             WITH ORDINALITY AS r(service,name,sender,forced,inherited,n)
         JOIN public.connections c ON c.service_id=r.service AND c.agent_id IS NOT NULL
         LEFT JOIN public.connection_params p ON p.connection_id=c.id AND p.param_name=r.name
         WHERE r.forced OR p.param_value=r.sender OR (r.inherited AND nullif(p.param_value,'') IS NULL)
         GROUP BY r.n HAVING count(DISTINCT c.agent_id)=1",
    )
    .bind(services)
    .bind(names)
    .bind(values)
    .bind(forced)
    .bind(defaults)
    .fetch_all(db)
    .await?;
    for n in unique {
        matched[positions[n as usize - 1]] = true;
    }
    Ok(matched)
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
    let Some((forced, global_matches)) = matching_defaults(&configuration, name, value)? else {
        return Ok(Vec::new());
    };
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
    services: Vec<i32>,
) -> Result<BTreeMap<i32, LocalParameters>, Error> {
    let mut projected = BTreeMap::<i32, LocalParameters>::new();
    for row in public_parameters(db, ids, services, None).await? {
        let local = projected.entry(row.connection_id).or_default();
        if row.configured_secret {
            local.configured.push(row.name.clone());
        }
        local.values.insert(row.name, row.value);
    }
    for parameters in projected.values_mut() {
        parameters.configured.sort();
    }
    Ok(projected)
}

#[derive(Serialize)]
pub(super) struct PublicParameter {
    id: i32,
    connection_id: i32,
    #[serde(rename = "param_name")]
    name: String,
    #[serde(rename = "param_value")]
    value: Option<String>,
    #[serde(skip)]
    configured_secret: bool,
}

pub(super) async fn parameter(
    db: &mut PgConnection,
    account: Metadata,
    name: &str,
) -> Result<Option<PublicParameter>, Error> {
    if !account.managed {
        return Ok(None);
    }
    Ok(public_parameters(db, vec![account.id], vec![account.service_id], Some(name))
        .await?
        .pop())
}

async fn public_parameters(
    db: &mut PgConnection,
    ids: Vec<i32>,
    services: Vec<i32>,
    name: Option<&str>,
) -> Result<Vec<PublicParameter>, Error> {
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    let mut unique = services.clone();
    unique.sort_unstable();
    unique.dedup();
    let mut protected_services = Vec::new();
    let mut protected_names = Vec::new();
    let declarations = connection_password_fields(db, &unique).await?;
    for service in unique {
        let Some(names) = declarations.get(&service) else {
            return Err(Error::Protocol(
                "missing Connection Service parameter declaration".into(),
            ));
        };
        for name in names {
            protected_services.push(service);
            protected_names.push(name.as_str());
        }
    }
    let rows = query(
        "SELECT param.id,param.connection_id,param.param_name,secret.service_id IS NOT NULL AS declared_secret,
           CASE WHEN secret.service_id IS NULL THEN param.param_value END AS public_value,
           coalesce(param.param_value<>'', false) AS configured
         FROM public.connection_params param
         JOIN public.connections c ON c.id=param.connection_id
         LEFT JOIN unnest($2::int[], $3::text[]) secret(service_id, name)
           ON secret.service_id=c.service_id AND secret.name=param.param_name
         WHERE (c.id,c.service_id) IN (SELECT * FROM unnest($1::int[],$4::int[]))
           AND ($5::text IS NULL OR param.param_name=$5)",
    )
    .bind(ids)
    .bind(protected_services)
    .bind(protected_names)
    .bind(services)
    .bind(name)
    .fetch_all(db)
    .await?;
    rows.into_iter()
        .map(|row| {
            let value: Option<String> = row.try_get("public_value")?;
            let secret = row.try_get::<bool, _>("declared_secret")?
                || value.as_deref().is_some_and(is_sealed_connection_value);
            Ok(PublicParameter {
                id: row.try_get("id")?,
                connection_id: row.try_get("connection_id")?,
                name: row.try_get("param_name")?,
                value: if secret { None } else { value },
                configured_secret: secret && row.try_get("configured")?,
            })
        })
        .collect()
}
