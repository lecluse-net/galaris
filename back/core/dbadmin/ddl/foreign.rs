use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};
use sqlx::{PgConnection, types::Json};

use super::{
    Ddl, Kind, acl,
    event::{Action, Structural},
    ident, literal, qualified, valid_schema,
};
use crate::core::dbadmin::DbAdminError;

pub type Options = BTreeMap<String, Option<String>>;

// Only documented non-secret PostgreSQL FDW options are exported as values.
// For other wrappers, values stay in PostgreSQL because their meaning is wrapper-specific.
const PUBLIC_OPTIONS: &[&str] = &[
    "host",
    "hostaddr",
    "port",
    "dbname",
    "connect_timeout",
    "sslmode",
    "schema_name",
    "table_name",
    "column_name",
    "fetch_size",
    "batch_size",
    "use_remote_estimate",
    "fdw_startup_cost",
    "fdw_tuple_cost",
    "extensions",
    "updatable",
    "truncatable",
    "async_capable",
    "keep_connections",
    "parallel_commit",
    "parallel_abort",
    "user",
    "password_required",
];

#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct ForeignData {
    pub wrappers: BTreeMap<String, Wrapper>,
    pub servers: BTreeMap<String, Server>,
    pub mappings: Vec<Mapping>,
    #[serde(skip_serializing_if = "BTreeSet::is_empty")]
    pub remove_wrappers: BTreeSet<String>,
    #[serde(skip_serializing_if = "BTreeSet::is_empty")]
    pub remove_servers: BTreeSet<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub remove_mappings: Vec<MappingIdentity>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize, sqlx::FromRow)]
#[serde(deny_unknown_fields)]
pub struct Extension {
    pub name: String,
    pub schema: String,
    pub version: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Wrapper {
    pub handler: Option<(String, String)>,
    pub validator: Option<(String, String)>,
    pub extension: Option<Extension>,
    #[serde(default)]
    pub options: Options,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub access: Option<acl::Access>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Server {
    pub wrapper: String,
    pub server_type: Option<String>,
    pub version: Option<String>,
    #[serde(default)]
    pub options: Options,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub access: Option<acl::Access>,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct MappingIdentity {
    pub server: String,
    pub role: Option<String>,
}

impl MappingIdentity {
    pub fn target(&self) -> String {
        let role = self
            .role
            .as_deref()
            .map(ident)
            .unwrap_or_else(|| "PUBLIC".into());
        format!("FOR {role} SERVER {}", ident(&self.server))
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Mapping {
    pub identity: MappingIdentity,
    /// None means PostgreSQL withheld the options from the current role.
    pub options: Option<Options>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ForeignTable {
    pub server: String,
    /// Allows the table options and backup scope to be checked without an extra server query.
    pub wrapper: String,
    #[serde(default)]
    pub options: Options,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub column_options: BTreeMap<String, Options>,
}

impl ForeignData {
    pub fn is_empty(&self) -> bool {
        self.wrappers.is_empty()
            && self.servers.is_empty()
            && self.mappings.is_empty()
            && !self.has_removals()
    }

    pub fn has_removals(&self) -> bool {
        !self.remove_wrappers.is_empty()
            || !self.remove_servers.is_empty()
            || !self.remove_mappings.is_empty()
    }

    pub fn validate(&self, ddl: &Ddl) -> Result<(), DbAdminError> {
        let mut mappings = BTreeSet::new();
        let mut removals = BTreeSet::new();
        if self
            .mappings
            .iter()
            .any(|entry| !mappings.insert(&entry.identity))
            || self
                .remove_mappings
                .iter()
                .any(|entry| !removals.insert(entry) || mappings.contains(entry))
            || self.remove_servers.iter().any(|name| {
                self.servers.contains_key(name)
                    || self
                        .mappings
                        .iter()
                        .any(|mapping| mapping.identity.server == *name)
            })
            || self.remove_wrappers.iter().any(|name| {
                self.wrappers.contains_key(name)
                    || self.servers.values().any(|server| server.wrapper == *name)
            })
        {
            return Err(DbAdminError::Message(
                "Conflicting foreign-data declarations",
            ));
        }
        let mut extensions = BTreeMap::new();
        for (name, wrapper) in &self.wrappers {
            if let Some(ext) = &wrapper.extension {
                if !valid_schema(&ext.schema)
                    || ext.name.is_empty()
                    || ext.version.is_empty()
                    || ddl.remove_schemas.contains(&ext.schema)
                    || extensions
                        .insert(&ext.name, ext)
                        .is_some_and(|previous| previous != ext)
                    || ddl.schemas.get(&ext.schema).is_some_and(|schema| {
                        schema.objects.values().any(|object| {
                            object.kind == Kind::Extension
                                && object.name == ext.name
                                && object.definition != ext.version
                        })
                    })
                {
                    return Err(DbAdminError::Message(
                        "Invalid or conflicting foreign-data extension",
                    ));
                }
            }
            validate_options(name, &wrapper.options)?;
            validate_access(name, wrapper.access.as_ref())?;
        }
        for (name, server) in &self.servers {
            validate_options(&server.wrapper, &server.options)?;
            validate_access(name, server.access.as_ref())?;
        }
        // The current wrapper is checked when planning a mapping; the manifest
        // does not need to own a server to create a mapping for it.
        for schema in ddl.schemas.values() {
            for table in schema.tables.values() {
                if let Some(foreign) = &table.foreign {
                    if self.remove_servers.contains(&foreign.server)
                        || self.remove_wrappers.contains(&foreign.wrapper)
                        || self
                            .servers
                            .get(&foreign.server)
                            .is_some_and(|srv| srv.wrapper != foreign.wrapper)
                        || foreign
                            .column_options
                            .keys()
                            .any(|name| !table.columns.iter().any(|column| column.name == *name))
                    {
                        return Err(DbAdminError::Message(
                            "Invalid foreign-table dependency or column option",
                        ));
                    }
                    validate_options(&foreign.wrapper, &foreign.options)?;
                    for options in foreign.column_options.values() {
                        validate_options(&foreign.wrapper, options)?;
                    }
                }
            }
        }
        Ok(())
    }
}

fn validate_access(name: &str, access: Option<&acl::Access>) -> Result<(), DbAdminError> {
    if access.is_some_and(|access| !access.valid_for(&[acl::Privilege::Usage])) {
        return Err(DbAdminError::Plan(format!(
            "Invalid foreign-data privileges for {}",
            ident(name)
        )));
    }
    Ok(())
}

pub fn validate_options(wrapper: &str, values: &Options) -> Result<(), DbAdminError> {
    if values.iter().any(|(key, value)| {
        value.is_some() && (wrapper != "postgres_fdw" || !PUBLIC_OPTIONS.contains(&key.as_str()))
    }) {
        return Err(DbAdminError::Message(
            "Protected foreign-data options must be provisioned outside the DDL document",
        ));
    }
    Ok(())
}

pub fn changes(old: &Options, target: &Options, adding: bool) -> Result<String, DbAdminError> {
    let mut clauses = Vec::new();
    for (key, value) in target {
        match (old.get(key), value) {
            (None, None) => {
                return Err(DbAdminError::Plan(format!(
                    "Provision the protected foreign-data option {} before applying this DDL",
                    ident(key)
                )));
            }
            (_, None) => {}
            (previous, Some(value)) if previous.and_then(Option::as_ref) != Some(value) => {
                let operation = if adding {
                    ""
                } else if previous.is_some() {
                    "SET "
                } else {
                    "ADD "
                };
                clauses.push(format!("{operation}{} {}", ident(key), literal(value)));
            }
            _ => {}
        }
    }
    // Omitting a protected option never erases credentials from a live mapping.
    for (key, value) in old {
        if value.is_some() && !target.contains_key(key) {
            clauses.push(format!("DROP {}", ident(key)));
        }
    }
    Ok(if clauses.is_empty() {
        String::new()
    } else {
        format!(" OPTIONS ({})", clauses.join(", "))
    })
}

#[derive(sqlx::FromRow)]
struct WrapperRow {
    name: String,
    handler_schema: Option<String>,
    handler_name: Option<String>,
    validator_schema: Option<String>,
    validator_name: Option<String>,
    extension: Option<String>,
    extension_schema: Option<String>,
    extension_version: Option<String>,
    options: String,
    access: Json<acl::Access>,
}

#[derive(sqlx::FromRow)]
struct ServerRow {
    name: String,
    wrapper: String,
    server_type: Option<String>,
    version: Option<String>,
    options: String,
    access: Json<acl::Access>,
}

#[derive(sqlx::FromRow)]
struct MappingRow {
    server: String,
    role: Option<String>,
    options: Option<String>,
}

pub async fn inspect(connection: &mut PgConnection) -> Result<ForeignData, DbAdminError> {
    let wrapper_access = acl::catalog_access(
        "w.fdwowner",
        "w.fdwacl",
        'F',
        "obj_description(w.oid, 'pg_foreign_data_wrapper')",
    );
    let wrappers: Vec<WrapperRow> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT w.fdwname::text AS name, hn.nspname::text AS handler_schema, h.proname::text AS handler_name,
              vn.nspname::text AS validator_schema, v.proname::text AS validator_name,
              e.extname::text AS extension, en.nspname::text AS extension_schema, e.extversion AS extension_version,
              coalesce((SELECT jsonb_object_agg(o.option_name, CASE WHEN w.fdwname = 'postgres_fdw'
                  AND o.option_name = ANY($1) THEN o.option_value END)
                  FROM pg_options_to_table(w.fdwoptions) o), '{{}}'::jsonb)::text AS options,
              {wrapper_access} AS access
         FROM pg_foreign_data_wrapper w LEFT JOIN pg_proc h ON h.oid = w.fdwhandler
         LEFT JOIN pg_namespace hn ON hn.oid = h.pronamespace LEFT JOIN pg_proc v ON v.oid = w.fdwvalidator
         LEFT JOIN pg_namespace vn ON vn.oid = v.pronamespace LEFT JOIN pg_depend d ON
            d.classid = 'pg_foreign_data_wrapper'::regclass AND d.objid = w.oid AND d.deptype = 'e'
         LEFT JOIN pg_extension e ON e.oid = d.refobjid LEFT JOIN pg_namespace en ON en.oid = e.extnamespace"
    ))).bind(PUBLIC_OPTIONS).fetch_all(&mut *connection).await?;
    let server_access = acl::catalog_access(
        "s.srvowner",
        "s.srvacl",
        'S',
        "obj_description(s.oid, 'pg_foreign_server')",
    );
    let servers: Vec<ServerRow> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT s.srvname::text AS name, w.fdwname::text AS wrapper, s.srvtype AS server_type, s.srvversion AS version,
              coalesce((SELECT jsonb_object_agg(o.option_name, CASE WHEN w.fdwname = 'postgres_fdw'
                  AND o.option_name = ANY($1) THEN o.option_value END)
                  FROM pg_options_to_table(s.srvoptions) o), '{{}}'::jsonb)::text AS options,
              {server_access} AS access
         FROM pg_foreign_server s JOIN pg_foreign_data_wrapper w ON w.oid = s.srvfdw"
    ))).bind(PUBLIC_OPTIONS).fetch_all(&mut *connection).await?;
    let mappings: Vec<MappingRow> = sqlx::query_as(
        "SELECT m.srvname::text AS server, CASE WHEN m.umuser <> 0 THEN m.usename::text END AS role,
              CASE WHEN m.umoptions IS NOT NULL OR current_setting('is_superuser') = 'on'
                  THEN coalesce((SELECT jsonb_object_agg(o.option_name, CASE WHEN w.fdwname = 'postgres_fdw'
                     AND o.option_name = ANY($1) THEN o.option_value END)
                     FROM pg_options_to_table(m.umoptions) o), '{}'::jsonb)::text END AS options
         FROM pg_user_mappings m JOIN pg_foreign_server s ON s.oid = m.srvid
         JOIN pg_foreign_data_wrapper w ON w.oid = s.srvfdw
         ORDER BY m.srvname, m.usename"
    ).bind(PUBLIC_OPTIONS).fetch_all(connection).await?;
    Ok(ForeignData {
        wrappers: wrappers
            .into_iter()
            .map(|w| {
                let extension = w
                    .extension
                    .zip(w.extension_schema)
                    .zip(w.extension_version)
                    .map(|((name, schema), version)| Extension {
                        name,
                        schema,
                        version,
                    });
                Ok((
                    w.name,
                    Wrapper {
                        handler: w.handler_schema.zip(w.handler_name),
                        validator: w.validator_schema.zip(w.validator_name),
                        extension,
                        options: parse(&w.options)?,
                        access: Some(w.access.0),
                    },
                ))
            })
            .collect::<Result<_, DbAdminError>>()?,
        servers: servers
            .into_iter()
            .map(|s| {
                Ok((
                    s.name,
                    Server {
                        wrapper: s.wrapper,
                        server_type: s.server_type,
                        version: s.version,
                        options: parse(&s.options)?,
                        access: Some(s.access.0),
                    },
                ))
            })
            .collect::<Result<_, DbAdminError>>()?,
        mappings: mappings
            .into_iter()
            .map(|m| {
                Ok(Mapping {
                    identity: MappingIdentity {
                        server: m.server,
                        role: m.role,
                    },
                    options: m.options.as_deref().map(parse).transpose()?,
                })
            })
            .collect::<Result<_, DbAdminError>>()?,
        ..ForeignData::default()
    })
}

pub async fn tables(
    connection: &mut PgConnection,
    schema: &str,
) -> Result<BTreeMap<String, ForeignTable>, DbAdminError> {
    #[derive(sqlx::FromRow)]
    struct Row {
        name: String,
        server: String,
        wrapper: String,
        options: String,
        column_options: String,
    }
    let rows: Vec<Row> = sqlx::query_as(
        "SELECT c.relname::text AS name, s.srvname::text AS server, w.fdwname::text AS wrapper,
           coalesce((SELECT jsonb_object_agg(o.option_name, CASE WHEN w.fdwname = 'postgres_fdw'
                 AND o.option_name = ANY($2) THEN o.option_value END)
                 FROM pg_options_to_table(f.ftoptions) o), '{}'::jsonb)::text AS options,
           coalesce((SELECT jsonb_object_agg(a.attname, (SELECT jsonb_object_agg(o.option_name,
               CASE WHEN w.fdwname = 'postgres_fdw' AND o.option_name = ANY($2) THEN o.option_value END)
               FROM pg_options_to_table(a.attfdwoptions) o))
               FROM pg_attribute a WHERE a.attrelid = c.oid AND a.attnum > 0 AND NOT a.attisdropped
               AND cardinality(a.attfdwoptions) > 0), '{}'::jsonb)::text AS column_options
         FROM pg_foreign_table f JOIN pg_class c ON c.oid = f.ftrelid JOIN pg_namespace n ON n.oid = c.relnamespace
         JOIN pg_foreign_server s ON s.oid = f.ftserver JOIN pg_foreign_data_wrapper w ON w.oid = s.srvfdw
         WHERE n.nspname = $1"
    ).bind(schema).bind(PUBLIC_OPTIONS).fetch_all(connection).await?;
    rows.into_iter()
        .map(|row| {
            Ok((
                row.name,
                ForeignTable {
                    server: row.server,
                    wrapper: row.wrapper,
                    options: parse(&row.options)?,
                    column_options: serde_json::from_str(&row.column_options).map_err(|_| {
                        DbAdminError::Message("Invalid PostgreSQL foreign-column options")
                    })?,
                },
            ))
        })
        .collect()
}

fn parse(json: &str) -> Result<Options, DbAdminError> {
    serde_json::from_str(json)
        .map_err(|_| DbAdminError::Message("Invalid PostgreSQL foreign-data options"))
}

pub fn routine(clause: &str, value: &Option<(String, String)>) -> String {
    value
        .as_ref()
        .map(|(schema, name)| format!("{clause} {}", qualified(schema, name)))
        .unwrap_or_else(|| format!("NO {clause}"))
}

pub struct Operation {
    pub order: u8,
    pub kind: Structural,
    pub object: String,
    pub action: Action,
    pub sql: String,
}

enum AccessObject {
    Wrapper,
    Server,
}

fn access_operations(
    object: AccessObject,
    name: &str,
    previous: Option<&acl::Access>,
    desired: Option<&acl::Access>,
) -> Result<Vec<Operation>, DbAdminError> {
    let Some(access) = desired else {
        return Ok(Vec::new());
    };
    // Apply the wrapper's grants before transferring ownership of any server
    // that may require USAGE on that wrapper.
    let (order, kind, definition, privilege_target, grantees_source) = match object {
        AccessObject::Wrapper => (
            96,
            Structural::ForeignDataWrapper,
            "FOREIGN DATA WRAPPER",
            "FOREIGN DATA WRAPPER",
            "pg_foreign_data_wrapper CROSS JOIN LATERAL
             aclexplode(coalesce(fdwacl, acldefault('F', fdwowner))) a WHERE fdwname =",
        ),
        AccessObject::Server => (
            98,
            Structural::ForeignServer,
            "SERVER",
            "FOREIGN SERVER",
            "pg_foreign_server CROSS JOIN LATERAL
             aclexplode(coalesce(srvacl, acldefault('S', srvowner))) a WHERE srvname =",
        ),
    };
    let quoted = ident(name);
    let mut steps = Vec::new();
    let mut alter = |order, sql| {
        steps.push(Operation {
            order,
            kind,
            object: name.into(),
            action: Action::Alter,
            sql,
        })
    };
    if previous.is_none_or(|previous| previous.comment != access.comment) {
        let comment = access
            .comment
            .as_deref()
            .map_or_else(|| "NULL".into(), literal);
        alter(
            order,
            format!("COMMENT ON {definition} {quoted} IS {comment}"),
        );
    }
    let owner_changed = previous.is_none_or(|previous| previous.owner != access.owner);
    if owner_changed {
        alter(
            order,
            format!(
                "ALTER {definition} {quoted} OWNER TO {}",
                ident(&access.owner)
            ),
        );
    }
    if owner_changed || previous.is_none_or(|previous| previous.grants != access.grants) {
        let sql = acl::replace(
            &access.grants,
            &access.owner,
            &format!("{privilege_target} {quoted}"),
            &format!(
                "SELECT DISTINCT a.grantee FROM {grantees_source} {}",
                literal(name)
            ),
        )
        .ok_or_else(|| {
            DbAdminError::Plan(format!("Invalid grant chain for {definition} {quoted}"))
        })?;
        alter(order + 1, sql);
    }
    Ok(steps)
}

pub fn plan(before: &Ddl, desired: &Ddl, prune: bool) -> Result<Vec<Operation>, DbAdminError> {
    let old = &before.foreign_data;
    let new = &desired.foreign_data;
    new.validate(desired)?;
    if !prune
        && (new
            .remove_wrappers
            .iter()
            .any(|name| old.wrappers.contains_key(name))
            || new
                .remove_servers
                .iter()
                .any(|name| old.servers.contains_key(name))
            || new
                .remove_mappings
                .iter()
                .any(|key| old.mappings.iter().any(|mapping| mapping.identity == *key)))
    {
        return Err(DbAdminError::Message(
            "Foreign-data removal requires --prune",
        ));
    }
    for foreign in desired
        .schemas
        .values()
        .flat_map(|schema| schema.tables.values())
        .filter_map(|table| table.foreign.as_ref())
    {
        let server = new
            .servers
            .get(&foreign.server)
            .or_else(|| old.servers.get(&foreign.server));
        if !server.is_some_and(|server| server.wrapper == foreign.wrapper) {
            return Err(DbAdminError::Plan(format!(
                "Foreign table server {} must use wrapper {}",
                ident(&foreign.server),
                ident(&foreign.wrapper)
            )));
        }
    }
    let empty = Options::new();
    let mut steps = Vec::new();
    let mut push = |order, kind, object: &str, action, sql| {
        steps.push(Operation {
            order,
            kind,
            object: object.into(),
            action,
            sql,
        })
    };
    let mut extensions = BTreeSet::new();
    for (name, wrapper) in &new.wrappers {
        let quoted = ident(name);
        let kind = Structural::ForeignDataWrapper;
        if let Some(previous) = old.wrappers.get(name) {
            if previous.extension != wrapper.extension {
                let coordinated = previous
                    .extension
                    .as_ref()
                    .zip(wrapper.extension.as_ref())
                    .is_some_and(|(installed, expected)| {
                        installed.schema == expected.schema
                            && installed.name == expected.name
                            && desired.schemas.get(&expected.schema).is_some_and(|schema| {
                                schema.objects.values().any(|object| {
                                    object.kind == Kind::Extension
                                        && object.name == expected.name
                                        && object.definition == expected.version
                                })
                            })
                    });
                if !coordinated {
                    return Err(DbAdminError::Plan(format!(
                        "Change the extension explicitly before updating foreign-data wrapper {quoted}"
                    )));
                }
            }
            if previous.handler != wrapper.handler || previous.validator != wrapper.validator {
                push(
                    30,
                    kind,
                    name,
                    Action::Alter,
                    format!(
                        "ALTER FOREIGN DATA WRAPPER {quoted} {} {}",
                        routine("HANDLER", &wrapper.handler),
                        routine("VALIDATOR", &wrapper.validator)
                    ),
                );
            }
            let options = changes(&previous.options, &wrapper.options, false)?;
            if !options.is_empty() {
                push(
                    30,
                    kind,
                    name,
                    Action::Alter,
                    format!("ALTER FOREIGN DATA WRAPPER {quoted}{options}"),
                );
            }
        } else if let Some(extension) = &wrapper.extension {
            if extensions.insert(&extension.name) {
                let target_schema = ident(&extension.schema);
                push(
                    25,
                    kind,
                    name,
                    Action::Create,
                    format!("CREATE SCHEMA IF NOT EXISTS {target_schema}"),
                );
                push(
                    29,
                    kind,
                    name,
                    Action::Create,
                    format!(
                        "CREATE EXTENSION IF NOT EXISTS {} WITH SCHEMA {target_schema} VERSION {}",
                        ident(&extension.name),
                        literal(&extension.version)
                    ),
                );
            }
            let options = changes(&empty, &wrapper.options, false)?;
            if !options.is_empty() {
                push(
                    30,
                    kind,
                    name,
                    Action::Alter,
                    format!("ALTER FOREIGN DATA WRAPPER {quoted}{options}"),
                );
            }
        } else {
            let options = changes(&empty, &wrapper.options, true)?;
            push(
                30,
                kind,
                name,
                Action::Create,
                format!(
                    "CREATE FOREIGN DATA WRAPPER {quoted} {} {}{options}",
                    routine("HANDLER", &wrapper.handler),
                    routine("VALIDATOR", &wrapper.validator)
                ),
            );
        }
    }

    for (name, server) in &new.servers {
        let quoted = ident(name);
        let kind = Structural::ForeignServer;
        if let Some(previous) = old.servers.get(name) {
            if previous.wrapper != server.wrapper || previous.server_type != server.server_type {
                return Err(DbAdminError::Plan(format!(
                    "Changing the wrapper or type of server {quoted} needs a migration action"
                )));
            }
            let mut attributes = String::new();
            if previous.version != server.version {
                attributes = format!(
                    " VERSION {}",
                    server
                        .version
                        .as_deref()
                        .map(literal)
                        .unwrap_or_else(|| "NULL".into())
                );
            }
            attributes.push_str(&changes(&previous.options, &server.options, false)?);
            if !attributes.is_empty() {
                push(
                    31,
                    kind,
                    name,
                    Action::Alter,
                    format!("ALTER SERVER {quoted}{attributes}"),
                );
            }
        } else {
            let server_type = server
                .server_type
                .as_deref()
                .map(|value| format!(" TYPE {}", literal(value)))
                .unwrap_or_default();
            let version = server
                .version
                .as_deref()
                .map(|value| format!(" VERSION {}", literal(value)))
                .unwrap_or_default();
            let options = changes(&empty, &server.options, true)?;
            push(
                31,
                kind,
                name,
                Action::Create,
                format!(
                    "CREATE SERVER {quoted}{server_type}{version} FOREIGN DATA WRAPPER {}{options}",
                    ident(&server.wrapper)
                ),
            );
        }
    }

    let previous_mappings: BTreeMap<_, _> = old
        .mappings
        .iter()
        .map(|mapping| (&mapping.identity, mapping))
        .collect();
    for mapping in &new.mappings {
        let name = &mapping.identity.server;
        let server = new
            .servers
            .get(name)
            .or_else(|| old.servers.get(name))
            .ok_or(DbAdminError::Message(
                "A user mapping references an undeclared foreign server",
            ))?;
        let target = mapping.identity.target();
        let kind = Structural::UserMapping;
        let old_mapping = previous_mappings.get(&mapping.identity);
        if let Some(options) = &mapping.options {
            validate_options(&server.wrapper, options)?;
            if let Some(previous) = old_mapping {
                if let Some(old_options) = &previous.options {
                    let diff = changes(old_options, options, false)?;
                    if !diff.is_empty() {
                        push(
                            32,
                            kind,
                            &target,
                            Action::Alter,
                            format!("ALTER USER MAPPING {target}{diff}"),
                        );
                    }
                } else {
                    return Err(DbAdminError::Plan(format!(
                        "Current options of user mapping {target} are not visible"
                    )));
                }
            } else {
                let options = changes(&empty, options, true)?;
                push(
                    32,
                    kind,
                    &target,
                    Action::Create,
                    format!("CREATE USER MAPPING {target}{options}"),
                );
            }
        } else if old_mapping.is_none() {
            return Err(DbAdminError::Plan(format!(
                "Provision user mapping {target} whose options were not visible"
            )));
        }
    }

    for mapping in &new.remove_mappings {
        if previous_mappings.contains_key(mapping) {
            let target = mapping.target();
            push(
                17,
                Structural::UserMapping,
                &target,
                Action::Drop,
                format!("DROP USER MAPPING {target}"),
            );
        }
    }
    for server in &new.remove_servers {
        if old.servers.contains_key(server) {
            push(
                20,
                Structural::ForeignServer,
                server,
                Action::Drop,
                format!("DROP SERVER {} RESTRICT", ident(server)),
            );
        }
    }
    for wrapper in &new.remove_wrappers {
        if let Some(previous) = old.wrappers.get(wrapper) {
            if previous.extension.is_some() {
                return Err(DbAdminError::Message(
                    "Drop the extension to remove its foreign-data wrapper",
                ));
            }
            push(
                21,
                Structural::ForeignDataWrapper,
                wrapper,
                Action::Drop,
                format!("DROP FOREIGN DATA WRAPPER {} RESTRICT", ident(wrapper)),
            );
        }
    }
    for (name, wrapper) in &new.wrappers {
        steps.extend(access_operations(
            AccessObject::Wrapper,
            name,
            old.wrappers
                .get(name)
                .and_then(|wrapper| wrapper.access.as_ref()),
            wrapper.access.as_ref(),
        )?);
    }
    for (name, server) in &new.servers {
        steps.extend(access_operations(
            AccessObject::Server,
            name,
            old.servers
                .get(name)
                .and_then(|server| server.access.as_ref()),
            server.access.as_ref(),
        )?);
    }
    Ok(steps)
}
