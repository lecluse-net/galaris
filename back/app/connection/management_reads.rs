//! Local Connection administration, separate from runtime provider sessions.

use std::collections::BTreeMap;

use galaris_database::{Error, PgConnection, PgRow, Row, query};
use galaris_services::management_read::{connection_password_fields, is_sealed_connection_value};

pub const READ_PRIVILEGES: &[&str] = &["CONNECTION_ACCESS", "CONNECTION_EDIT"];
pub const DEFAULT_LIMIT: i64 = 50;
pub const MAX_LIMIT: i64 = 500;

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
    ).bind(actor).bind(global).bind(dialogue).bind(page.service_id).bind(page.agent_id)
        .bind(page.active_only).bind(page.skip).bind(page.limit).fetch_all(db).await?
        .into_iter().map(metadata).collect()
}

/// Ask for settings of an exact managed account. Unlike the paginated
/// directory, the incumbent's exact-ID global management read is not a
/// catalogue of live agents; local management still requires a live Agent.
pub async fn managed_account(
    db: &mut PgConnection, id: i64, actor: i32, global: bool,
) -> Result<Option<Metadata>, Error> {
    query(
        "SELECT c.id, c.service_id, c.agent_id, c.active, true AS managed
         FROM public.connections c JOIN public.agents a ON a.id=c.agent_id
         WHERE c.id=$1::bigint AND ($3 OR (a.user_id=$2 AND a.deleted_at IS NULL))",
    ).bind(id).bind(actor).bind(global).fetch_optional(db).await?.map(metadata).transpose()
}

#[derive(Default)]
pub struct LocalParameters {
    pub values: BTreeMap<String, Option<String>>,
    pub configured: Vec<String>,
}

/// Read a page's local settings, not the inherited Service values. The SQL
/// projection doesn't fetch declared password bytes and the remaining legacy
/// ciphertext is masked without decrypting. Dialogue-only rows are excluded
/// before any lookup of settings or declarations.
pub async fn local_parameters(
    db: &mut PgConnection, accounts: &[Metadata],
) -> Result<BTreeMap<i32, LocalParameters>, Error> {
    let ids = accounts.iter().filter(|account| account.managed)
        .map(|account| account.id).collect::<Vec<_>>();
    if ids.is_empty() { return Ok(BTreeMap::new()); }
    let mut services = accounts.iter().filter(|account| account.managed)
        .map(|account| account.service_id).collect::<Vec<_>>();
    services.sort_unstable();
    services.dedup();
    let mut protected_services = Vec::new();
    let mut protected_names = Vec::new();
    let declarations = connection_password_fields(db, &services).await?;
    for service in services {
        let Some(names) = declarations.get(&service) else {
            return Err(Error::Protocol("missing Connection Service parameter declaration".into()));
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
        values.values.insert(name, if secret { None } else { value });
    }
    for parameters in projected.values_mut() {
        parameters.configured.sort();
    }
    Ok(projected)
}
