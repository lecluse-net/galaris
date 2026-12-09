use std::collections::BTreeMap;

use sqlx::{FromRow, PgConnection};

use super::{DbAdminError, ident, literal};

pub(super) type Parameters = BTreeMap<String, String>;

#[derive(Default)]
pub(super) struct Scopes {
    pub(super) global: Parameters,
    pub(super) databases: BTreeMap<String, Parameters>,
}

#[derive(FromRow)]
struct CatalogEntry {
    role: String,
    database: Option<String>,
    settings: Vec<String>,
}

pub(super) async fn inspect(
    connection: &mut PgConnection,
    roles: &[String],
) -> Result<BTreeMap<String, Scopes>, DbAdminError> {
    let rows = sqlx::query_as::<_, CatalogEntry>(
        "SELECT r.rolname::text AS role, d.datname::text AS database,
                coalesce(s.setconfig, ARRAY[]::text[]) AS settings
         FROM pg_db_role_setting s
         JOIN pg_roles r ON r.oid = s.setrole
         LEFT JOIN pg_database d ON d.oid = s.setdatabase
         WHERE r.rolname::text = ANY($1) AND (s.setdatabase = 0 OR d.oid IS NOT NULL)",
    )
    .bind(roles)
    .fetch_all(connection)
    .await?;
    let mut result = BTreeMap::<String, Scopes>::new();
    for row in rows {
        let scopes = result.entry(row.role).or_default();
        let scope = match row.database {
            Some(database) => scopes.databases.entry(database).or_default(),
            None => &mut scopes.global,
        };
        for entry in row.settings {
            let (name, value) = entry.split_once('=').ok_or(DbAdminError::Message(
                "Invalid PostgreSQL role setting in the catalog",
            ))?;
            scope.insert(name.to_ascii_lowercase(), value.to_owned());
        }
    }
    Ok(result)
}

pub(super) fn normalize(
    role: &str,
    values: &mut Parameters,
    identifier_limit: usize,
) -> Result<(), DbAdminError> {
    let mut normalized = Parameters::new();
    for (name, value) in std::mem::take(values) {
        if name.contains(['=', '\0'])
            || name
                .split('.')
                .any(|part| part.is_empty() || part.len() > identifier_limit)
            || value.contains('\0')
            || normalized
                .insert(name.to_ascii_lowercase(), value)
                .is_some()
        {
            return Err(DbAdminError::Plan(format!(
                "Invalid or duplicate PostgreSQL setting {name:?} for role {role:?}"
            )));
        }
    }
    *values = normalized;
    Ok(())
}

pub(super) async fn missing_databases(
    connection: &mut PgConnection,
    names: &[String],
) -> Result<Vec<String>, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT name FROM unnest($1::text[]) AS requested(name)
         WHERE NOT EXISTS (SELECT FROM pg_database WHERE datname::text = name)
         ORDER BY name",
    )
    .bind(names)
    .fetch_all(connection)
    .await
}

pub(super) fn plan(
    target: &str,
    found: &Parameters,
    wanted: &Parameters,
    statements: &mut Vec<String>,
) {
    for name in found.keys().filter(|name| !wanted.contains_key(*name)) {
        statements.push(format!("{target} RESET {}", parameter_identifier(name)));
    }
    for (name, value) in wanted
        .iter()
        .filter(|(name, value)| found.get(*name) != Some(*value))
    {
        statements.push(set(target, name, value));
    }
}

fn parameter_identifier(name: &str) -> String {
    name.split('.').map(ident).collect::<Vec<_>>().join(".")
}

fn set(target: &str, name: &str, value: &str) -> String {
    let setting = format!("{target} SET {}", parameter_identifier(name));
    // Like pg_dump, distinguish GUC_LIST_QUOTE variables from ordinary
    // settings. SQL SET would turn a whole quoted list into one identifier.
    // FROM CURRENT preserves a raw list, including an empty search_path.
    // Ordinary settings keep their stored spelling, including units.
    if matches!(
        name,
        "search_path"
            | "temp_tablespaces"
            | "local_preload_libraries"
            | "session_preload_libraries"
            | "shared_preload_libraries"
            | "unix_socket_directories"
            | "output_plugin_libraries"
    ) {
        let name = literal(name);
        let value = literal(value);
        let assign = literal(&format!("{setting} FROM CURRENT"));
        let body = format!(
            "DECLARE previous text := pg_catalog.current_setting({name});
             BEGIN
                 PERFORM pg_catalog.set_config({name}, {value}, true);
                 EXECUTE {assign};
                 PERFORM pg_catalog.set_config({name}, previous, true);
             END"
        );
        return format!("DO {}", literal(&body));
    }
    format!("{setting} TO {}", literal(value))
}
