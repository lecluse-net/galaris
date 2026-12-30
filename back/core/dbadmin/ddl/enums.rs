use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};
use sqlx::{PgConnection, types::Json};
use uuid::Uuid;

use super::{Ddl, acl, ident, literal, qualified, search_path};
use crate::core::dbadmin::DbAdminError;

mod foreign_keys;
mod partitions;
mod views;

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct EnumType {
    pub values: Vec<String>,
    pub comment: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub access: Option<Access>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Access {
    pub owner: String,
    grants: BTreeSet<acl::Grant>,
}

impl Access {
    pub fn statement(&self, name: &str) -> Option<String> {
        if !self
            .grants
            .iter()
            .all(|grant| grant.privilege == Some(acl::Privilege::Usage))
            || !acl::valid(&self.grants, &self.owner)
        {
            return None;
        }
        acl::replace(
            &self.grants,
            &self.owner,
            &format!("TYPE {name}"),
            &format!(
                "SELECT DISTINCT a.grantee FROM pg_type t
                 CROSS JOIN LATERAL aclexplode(coalesce(t.typacl, acldefault('T', t.typowner))) a
                 WHERE t.oid = {}::regtype",
                literal(name)
            ),
        )
    }
}

pub async fn inspect(
    connection: &mut PgConnection,
    schema: &str,
) -> Result<BTreeMap<String, EnumType>, DbAdminError> {
    let rows: Vec<(String, Json<EnumType>)> = sqlx::query_as(
        "SELECT t.typname::text, jsonb_build_object(
            'values', ARRAY(SELECT e.enumlabel::text FROM pg_enum e
                            WHERE e.enumtypid = t.oid ORDER BY e.enumsortorder),
            'comment', obj_description(t.oid, 'pg_type'),
            'access', jsonb_build_object(
                'owner', pg_get_userbyid(t.typowner),
                'grants', coalesce((
                    SELECT jsonb_agg(jsonb_build_object(
                        'grantor', pg_get_userbyid(a.grantor),
                        'grantee', CASE WHEN a.grantee <> 0 THEN pg_get_userbyid(a.grantee) END,
                        'grantable', a.is_grantable, 'privilege', lower(a.privilege_type)
                    ))
                    FROM aclexplode(coalesce(t.typacl, acldefault('T', t.typowner))) a
                ), '[]'::jsonb)
            )
         )
         FROM pg_type t JOIN pg_namespace n ON n.oid = t.typnamespace
         WHERE n.nspname = $1 AND t.typtype = 'e' AND NOT EXISTS (
            SELECT FROM pg_depend d WHERE d.classid = 'pg_type'::regclass
            AND d.objid = t.oid AND d.deptype = 'e'
         )",
    )
    .bind(schema)
    .fetch_all(connection)
    .await?;
    Ok(rows
        .into_iter()
        .map(|(name, Json(value))| (name, value))
        .collect())
}

pub(super) type ColumnDefaults = BTreeMap<String, Option<String>>;

#[derive(Default)]
pub(super) struct Changes {
    pub(super) statements: BTreeMap<(String, String), Vec<String>>,
    pub(super) defaults: BTreeMap<(String, String), ColumnDefaults>,
    pub(super) replacement: Option<ReplacementGroup>,
}

pub(super) struct ReplacementGroup {
    pub(super) enums: BTreeSet<(String, String)>,
    pub(super) sql: String,
    pub(super) partition_tables: BTreeMap<(String, String), super::Table>,
}

pub fn value_list(values: &[String]) -> String {
    values
        .iter()
        .map(|value| literal(value))
        .collect::<Vec<_>>()
        .join(", ")
}

pub fn native_changes(
    name: &str,
    before: &[String],
    after: &[String],
    mapping: &BTreeMap<String, String>,
) -> Option<Vec<String>> {
    let labels: Vec<_> = before
        .iter()
        .map(|label| mapping.get(label).unwrap_or(label))
        .collect();
    if after
        .iter()
        .filter(|label| labels.contains(label))
        .ne(labels.iter().copied())
        || before
            .iter()
            .zip(&labels)
            .any(|(old, new)| old != *new && before.contains(new))
    {
        return None;
    }
    let mut statements = Vec::new();
    for (old, new) in before.iter().zip(&labels) {
        if old != *new {
            statements.push(format!(
                "ALTER TYPE {name} RENAME VALUE {} TO {}",
                literal(old),
                literal(new)
            ));
        }
    }
    let mut previous: Option<&String> = None;
    for (index, label) in after.iter().enumerate() {
        if !labels.contains(&label) {
            let position = previous
                .map(|previous| format!(" AFTER {}", literal(previous)))
                .or_else(|| {
                    after[index + 1..]
                        .iter()
                        .find(|candidate| labels.contains(candidate))
                        .map(|next| format!(" BEFORE {}", literal(next)))
                })
                .unwrap_or_default();
            statements.push(format!(
                "ALTER TYPE {name} ADD VALUE {}{position}",
                literal(label)
            ));
        }
        previous = Some(label);
    }
    Some(statements)
}

pub(super) async fn prepare(
    connection: &mut PgConnection,
    before: &Ddl,
    desired: &Ddl,
    prune: bool,
) -> Result<Changes, DbAdminError> {
    let mut changes = Changes::default();
    let empty = BTreeMap::new();
    let mut replacements = Vec::new();
    for (schema, enum_maps) in &desired.enum_mappings {
        for name in enum_maps.keys() {
            if !desired
                .schemas
                .get(schema)
                .is_some_and(|definition| definition.enums.contains_key(name))
            {
                return Err(DbAdminError::Plan(format!(
                    "ENUM mapping is outside the DDL scope: {schema}.{name}"
                )));
            }
        }
    }
    for (schema, target) in &desired.schemas {
        for (name, new) in &target.enums {
            if new.values.iter().collect::<BTreeSet<_>>().len() != new.values.len() {
                return Err(DbAdminError::Plan(format!(
                    "ENUM labels must be distinct: {schema}.{name}"
                )));
            }
            let Some(old) = before
                .schemas
                .get(schema)
                .and_then(|current| current.enums.get(name))
            else {
                continue;
            };
            if old.values == new.values {
                continue;
            }
            let enum_name = qualified(schema, name);
            let (owner, may_alter): (String, bool) = sqlx::query_as(
                "SELECT pg_get_userbyid(t.typowner)::text, pg_has_role(t.typowner, 'USAGE')
                 FROM pg_type t JOIN pg_namespace n ON n.oid = t.typnamespace
                 WHERE n.nspname = $1 AND t.typname = $2 AND t.typtype = 'e'",
            )
            .bind(schema)
            .bind(name)
            .fetch_one(&mut *connection)
            .await?;
            if !may_alter {
                let role: String = sqlx::query_scalar("SELECT current_user::text")
                    .fetch_one(&mut *connection)
                    .await?;
                return Err(DbAdminError::Plan(format!(
                    "Role {role} cannot alter ENUM {enum_name} owned by {owner}"
                )));
            }
            let mapping = desired
                .enum_mappings
                .get(schema)
                .and_then(|one| one.get(name));
            let provided = mapping.unwrap_or(&empty);
            if provided
                .iter()
                .any(|(from, to)| !old.values.contains(from) || !new.values.contains(to))
                || old
                    .values
                    .iter()
                    .any(|value| !new.values.contains(provided.get(value).unwrap_or(value)))
            {
                return Err(DbAdminError::Plan(format!(
                    "An explicit mapping is required for every removed ENUM label: {enum_name}"
                )));
            }
            // Supplying an identity mapping on an addition also permits a
            // replacement when other statements need the new label immediately.
            let requires_replacement = mapping.is_some()
                && old
                    .values
                    .iter()
                    .all(|value| provided.get(value).is_none_or(|next| next == value))
                && old.values.len() < new.values.len();
            let native = native_changes(&enum_name, &old.values, &new.values, provided);
            match native {
                Some(statements) if !requires_replacement => {
                    changes
                        .statements
                        .insert((schema.clone(), name.clone()), statements);
                }
                _ if mapping.is_some() => {
                    replacements.push(Replacement {
                        schema,
                        name,
                        owner,
                        old,
                        new,
                        mapping: provided,
                    });
                }
                _ => {
                    return Err(DbAdminError::Plan(format!(
                        "An explicit ENUM mapping is required to reorder labels: {enum_name}"
                    )));
                }
            }
        }
    }
    if !replacements.is_empty() {
        let native_statements = std::mem::take(&mut changes.statements);
        changes.replacement = Some(
            grouped_replacement(
                connection,
                &replacements,
                native_statements,
                before,
                desired,
                prune,
                &mut changes.defaults,
            )
            .await?,
        );
    }
    Ok(changes)
}

#[derive(sqlx::FromRow)]
struct ColumnDependency {
    table_oid: i64,
    schema: String,
    table_name: String,
    column: String,
    partition_root: Option<i64>,
    partition_parent: Option<i64>,
    direct_partition_key: bool,
    is_array: bool,
    type_name: String,
    unsupported: bool,
    default_expression: Option<String>,
    default_label: Option<String>,
    default_is_null: bool,
    storage: String,
    type_storage: String,
    compression: String,
}

fn array_mapping(expression: &str, labels: &[(&str, &str, String)]) -> String {
    let mut expression = expression.to_owned();
    // Rewrite through distinct markers so mappings are simultaneous, including swaps.
    for (from, _, marker) in labels {
        expression = format!(
            "pg_catalog.array_replace({expression}, {}, {})",
            literal(from),
            literal(marker)
        );
    }
    for (_, to, marker) in labels {
        expression = format!(
            "pg_catalog.array_replace({expression}, {}, {})",
            literal(marker),
            literal(to)
        );
    }
    expression
}

fn array_literal(expression: &str, type_name: &str) -> Option<String> {
    let quoted = expression.strip_suffix(type_name)?.strip_suffix("::")?;
    let (quoted, escaped) = quoted
        .strip_prefix('E')
        .map_or((quoted, false), |value| (value, true));
    let mut contents = quoted.strip_prefix('\'')?.strip_suffix('\'')?.chars();
    let mut value = String::new();
    while let Some(character) = contents.next() {
        if (character == '\'' || character == '\\' && escaped) && contents.next()? != character {
            return None;
        }
        value.push(character);
    }
    Some(value)
}

struct Replacement<'a> {
    schema: &'a str,
    name: &'a str,
    owner: String,
    old: &'a EnumType,
    new: &'a EnumType,
    mapping: &'a BTreeMap<String, String>,
}

impl Replacement<'_> {
    fn array_labels(&self) -> Vec<(&str, &str, String)> {
        self.mapping
            .iter()
            .filter(|(from, to)| from != to)
            .enumerate()
            .map(|(index, (from, to))| {
                let mut marker = format!("dbadmin-enum-array-{index}:");
                while self.old.values.contains(&marker) || self.new.values.contains(&marker) {
                    marker.push(':');
                }
                (from.as_str(), to.as_str(), marker)
            })
            .collect()
    }
}

type TableDefaults = BTreeMap<(String, String), ColumnDefaults>;

struct TypeReplacement {
    tables: BTreeSet<String>,
    validate: Option<String>,
    create: Vec<String>,
    drop_defaults: Vec<String>,
    columns: BTreeMap<String, Vec<String>>,
    restore_options: Vec<String>,
    restore_defaults: Vec<String>,
    restore_access: Vec<String>,
    drop_old: String,
}

fn declared_default<'a>(
    column: &ColumnDependency,
    before: &Ddl,
    desired: &'a Ddl,
) -> Option<&'a Option<String>> {
    let previous = before
        .schemas
        .get(&column.schema)?
        .tables
        .get(&column.table_name)?
        .columns
        .iter()
        .find(|candidate| candidate.name == column.column)?;
    let wanted = desired
        .schemas
        .get(&column.schema)?
        .tables
        .get(&column.table_name)?
        .columns
        .iter()
        .find(|candidate| candidate.name == column.column)?;
    (previous.data_type == wanted.data_type
        && previous.collation == wanted.collation
        && !wanted.generated
        && previous.default != wanted.default)
        .then_some(&wanted.default)
}

async fn prepare_type_replacement(
    connection: &mut PgConnection,
    replacement: &Replacement<'_>,
    before: &Ddl,
    desired: &Ddl,
    defaults: &mut TableDefaults,
    rebuilt_partitions: &BTreeSet<i64>,
) -> Result<TypeReplacement, DbAdminError> {
    let Replacement {
        schema,
        name,
        ref owner,
        old,
        new,
        mapping,
    } = *replacement;
    search_path(connection, schema).await?;
    let qualified_name = qualified(schema, name);
    let custom_acl: bool = sqlx::query_scalar(
        "SELECT t.typacl IS NOT NULL OR EXISTS (SELECT FROM pg_default_acl a WHERE
              a.defaclrole = (SELECT oid FROM pg_roles WHERE rolname = current_user)
              AND a.defaclobjtype = 'T' AND a.defaclnamespace IN (0, t.typnamespace))
         FROM pg_type t JOIN pg_namespace n ON n.oid = t.typnamespace
         WHERE n.nspname = $1 AND t.typname = $2 AND t.typtype = 'e'",
    )
    .bind(schema)
    .bind(name)
    .fetch_one(&mut *connection)
    .await?;
    let restore_acl = if custom_acl {
        let statement = old
            .access
            .as_ref()
            .and_then(|access| access.statement(&qualified_name))
            .ok_or_else(|| {
                DbAdminError::Plan(format!("Invalid privileges for ENUM {qualified_name}"))
            })?;
        Some(statement)
    } else {
        None
    };
    let columns: Vec<ColumnDependency> = sqlx::query_as(
        "SELECT c.oid::bigint AS table_oid,
            n.nspname::text AS schema, c.relname::text AS table_name, a.attname::text AS column,
            pg_partition_root(c.oid)::oid::bigint AS partition_root,
            parent.inhparent::bigint AS partition_parent,
            coalesce(a.attnum = ANY(p.partattrs), false) AS direct_partition_key,
            a.atttypid = t.typarray AS is_array, format_type(a.atttypid, NULL) AS type_name,
            a.attstorage::text AS storage, ct.typstorage::text AS type_storage,
            a.attcompression::text AS compression,
            (c.relkind NOT IN ('r', 'p') OR a.attgenerated <> ''
             OR c.relispartition AND (parent.inhparent IS NULL OR parent.inhdetachpending)
             OR c.relkind = 'r' AND NOT c.relispartition
                AND EXISTS (SELECT FROM pg_inherits i WHERE c.oid IN (i.inhrelid, i.inhparent))) AS unsupported,
            pg_get_expr(d.adbin, d.adrelid) AS default_expression,
            (SELECT e.enumlabel::text FROM pg_enum e WHERE e.enumtypid = t.oid AND
              pg_get_expr(d.adbin, d.adrelid) = format('%L::%s', e.enumlabel, format_type(t.oid, NULL))) AS default_label,
            coalesce(pg_get_expr(d.adbin, d.adrelid) IN ('NULL', 'NULL::' || format_type(a.atttypid, NULL)), false) AS default_is_null
         FROM pg_type t JOIN pg_namespace tn ON tn.oid = t.typnamespace
         JOIN pg_attribute a ON a.atttypid IN (t.oid, t.typarray)
         JOIN pg_type ct ON ct.oid = a.atttypid
         JOIN pg_class c ON c.oid = a.attrelid JOIN pg_namespace n ON n.oid = c.relnamespace
         LEFT JOIN pg_inherits parent ON c.relispartition AND parent.inhrelid = c.oid
         LEFT JOIN pg_partitioned_table p ON p.partrelid = c.oid
         LEFT JOIN pg_attrdef d ON d.adrelid = c.oid AND d.adnum = a.attnum
         WHERE tn.nspname = $1 AND t.typname = $2 AND a.attnum > 0 AND NOT a.attisdropped
         AND c.relkind NOT IN ('i', 'I', 'v', 'm')
         ORDER BY n.nspname, c.relname, a.attnum",
    ).bind(schema).bind(name).fetch_all(&mut *connection).await?;
    let columns = columns.into_iter()
        .filter(|column| !rebuilt_partitions.contains(&column.table_oid))
        .collect::<Vec<_>>();
    let unique_tables: BTreeSet<_> = columns
        .iter()
        .filter(|column| column.partition_parent.is_none())
        .map(|column| qualified(&column.schema, &column.table_name))
        .collect();
    let array_labels = replacement.array_labels();
    let mut guards = Vec::new();
    let mut partition_members = BTreeMap::<i64, BTreeSet<i64>>::new();
    let mut drop_defaults = Vec::new();
    let mut rewrite_columns = BTreeMap::<String, Vec<String>>::new();
    let mut restore_options = Vec::new();
    let mut restore_defaults = Vec::new();
    let cases = old
        .values
        .iter()
        .map(|old| {
            format!(
                "WHEN {} THEN {}",
                literal(old),
                literal(mapping.get(old).unwrap_or(old))
            )
        })
        .collect::<Vec<_>>()
        .join(" ");
    for column in columns {
        let table = qualified(&column.schema, &column.table_name);
        let field = ident(&column.column);
        if column.unsupported {
            return Err(DbAdminError::Plan(format!(
                "Unsupported ENUM dependency on {table}.{field}"
            )));
        }
        if column.direct_partition_key {
            return Err(DbAdminError::Plan(format!(
                "Cannot replace ENUM used by partition key {table}.{field}"
            )));
        }
        let column_type = if column.is_array {
            format!("{qualified_name}[]")
        } else {
            qualified_name.clone()
        };
        let expected = column
            .default_expression
            .as_deref()
            .map(literal)
            .unwrap_or_else(|| "NULL::text".into());
        let parent_guard = match (column.partition_root, column.partition_parent) {
            (Some(root), parent) => {
                partition_members.entry(root).or_default().insert(column.table_oid);
                format!(
                    "(SELECT i.inhparent::bigint FROM pg_inherits i
                      WHERE i.inhrelid = a.attrelid) IS NOT DISTINCT FROM {}
                     AND NOT EXISTS (SELECT FROM pg_inherits i WHERE i.inhrelid = a.attrelid AND i.inhdetachpending)",
                    parent.map_or_else(|| "NULL::bigint".into(), |oid| oid.to_string())
                )
            }
            (None, _) => "NOT EXISTS (SELECT FROM pg_inherits i WHERE a.attrelid IN (i.inhrelid, i.inhparent))".into(),
        };
        guards.push(format!(
            "IF NOT EXISTS (
               SELECT FROM pg_attribute a LEFT JOIN pg_attrdef d ON d.adrelid = a.attrelid AND d.adnum = a.attnum
               WHERE a.attrelid = {}::regclass AND a.attname = {} AND a.atttypid = {}::regtype
               AND a.attrelid::bigint = {}
               AND a.attstorage::text = {} AND a.attcompression::text = {}
               AND pg_get_expr(d.adbin, d.adrelid) IS NOT DISTINCT FROM {expected}
               AND {parent_guard}
             ) THEN RAISE EXCEPTION 'ENUM column changed since inspection'; END IF;",
            literal(&table), literal(&column.column), literal(&column_type), column.table_oid,
            literal(&column.storage), literal(&column.compression),
        ));
        // The ENUM rewrite assigns a new type OID and resets both settings.
        // Restore the existing values even on dependent tables outside the
        // requested schemas. The ordinary DDL phase can then override them.
        let options = super::ColumnOptions::from_catalogue(
            &column.storage, &column.type_storage, &column.compression, None, BTreeMap::new(),
        )?;
        restore_options.extend(options.alterations(None, false, false).into_iter().map(|clause| {
            format!("ALTER TABLE ONLY {table} ALTER COLUMN {field} {clause}")
        }));
        let prefix = format!("ALTER TABLE {table} ALTER COLUMN {field}");
        if column.partition_parent.is_none() {
            // Recursing from the root rewrites each partition once. ELSE retains
            // unexpected values so that PostgreSQL rejects them during the cast.
            let expression = if column.is_array {
                array_mapping(&format!("{field}::text[]"), &array_labels)
            } else if cases.is_empty() {
                format!("{field}::text")
            } else {
                format!("CASE {field}::text {cases} ELSE {field}::text END")
            };
            rewrite_columns
                .entry(table.clone())
                .or_default()
                .push(format!(
                    "ALTER COLUMN {field} TYPE {column_type} USING ({expression})::{column_type}"
                ));
        }
        let declared = declared_default(&column, before, desired);
        if let Some(default) = declared {
            defaults
                .entry((column.schema.clone(), column.table_name.clone()))
                .or_default()
                .insert(column.column.clone(), default.clone());
        }
        if let Some(old_default) = column.default_expression.as_deref() {
            // A partition may override its parent's default or have none. Drop
            // each default locally before rewriting the entire tree.
            let prefix = if column.partition_root.is_some() {
                format!("ALTER TABLE ONLY {table} ALTER COLUMN {field}")
            } else {
                prefix
            };
            drop_defaults.push(format!("{prefix} DROP DEFAULT"));
            if declared.is_some() {
                // The table plan installs the requested default after the ENUM
                // conversion, with the table's search path and local scope.
                continue;
            }
            let value = if let Some(label) = column.default_label {
                format!(
                    "{}::{column_type}",
                    literal(mapping.get(&label).unwrap_or(&label))
                )
            } else if column.default_is_null {
                format!("NULL::{column_type}")
            } else if let Some(value) = column
                .is_array
                .then(|| array_literal(old_default, &column.type_name))
                .flatten()
            {
                let expression = array_mapping("$1::text[]", &array_labels);
                let value: String = sqlx::query_scalar(sqlx::AssertSqlSafe(format!("SELECT ({expression})::text")))
                    .bind(value)
                    .fetch_one(&mut *connection)
                    .await?;
                format!("{}::{column_type}", literal(&value))
            } else {
                // Reparse the catalogue expression against the new type. Its
                // value is still computed by PostgreSQL when writing a row.
                format!("({old_default})")
            };
            restore_defaults.push(format!("{prefix} SET DEFAULT {value}"));
        }
    }
    for (root, members) in partition_members {
        let members = members
            .into_iter()
            .map(|oid| oid.to_string())
            .collect::<Vec<_>>()
            .join(", ");
        guards.push(format!(
            "IF (SELECT array_agg(relid::oid::bigint ORDER BY relid::oid)
                   FROM pg_partition_tree({root}::oid::regclass)) IS DISTINCT FROM ARRAY[{members}]::bigint[]
             THEN RAISE EXCEPTION 'ENUM partition hierarchy changed since inspection'; END IF;"
        ));
    }
    let temporary = format!("dbadmin_enum_{}", Uuid::new_v4().simple());
    let validation = (!guards.is_empty()).then(|| {
        format!(
            "DO {}",
            literal(&format!("BEGIN {} END", guards.join("\n")))
        )
    });
    let old_name = qualified(schema, &temporary);
    let create = vec![
        format!("ALTER TYPE {qualified_name} RENAME TO {}", ident(&temporary)),
        format!("DO {}", literal(&format!(
            "BEGIN IF (SELECT coalesce(array_agg(enumlabel::text ORDER BY enumsortorder), ARRAY[]::text[])
             FROM pg_enum WHERE enumtypid = {}::regtype) IS DISTINCT FROM ARRAY[{}]::text[]
             THEN RAISE EXCEPTION 'ENUM labels changed since inspection'; END IF; END",
            literal(&old_name), value_list(&old.values),
        ))),
        format!("CREATE TYPE {qualified_name} AS ENUM ({})", value_list(&new.values)),
    ];
    let mut restore_access = Vec::new();
    if let Some(comment) = &new.comment {
        restore_access.push(format!(
            "COMMENT ON TYPE {qualified_name} IS {}",
            literal(comment)
        ));
    }
    restore_access.push(format!(
        "ALTER TYPE {qualified_name} OWNER TO {}",
        ident(owner)
    ));
    restore_access.extend(restore_acl);
    Ok(TypeReplacement {
        tables: unique_tables,
        validate: validation,
        create,
        drop_defaults,
        columns: rewrite_columns,
        restore_options,
        restore_defaults,
        restore_access,
        drop_old: format!("DROP TYPE {old_name} RESTRICT"),
    })
}

fn select_schema(schema: &str) -> String {
    format!(
        "SELECT set_config('search_path', {} ||
         CASE WHEN current_setting({}, true) = 'on' THEN ', pg_temp' ELSE '' END, true)",
        literal(&ident(schema)),
        literal(super::migrate::SNAPSHOT_SETTING)
    )
}

async fn grouped_replacement(
    connection: &mut PgConnection,
    replacements: &[Replacement<'_>],
    native_statements: BTreeMap<(String, String), Vec<String>>,
    before: &Ddl,
    desired: &Ddl,
    prune: bool,
    defaults: &mut TableDefaults,
) -> Result<ReplacementGroup, DbAdminError> {
    let view_schema = replacements[0].schema;
    let partitions = partitions::prepare(connection, replacements, desired).await?;
    let empty = BTreeSet::new();
    let rebuilt_partitions = partitions.as_ref().map_or(&empty, |tree| &tree.tables);
    search_path(connection, view_schema).await?;
    let views = views::inspect(connection, replacements).await?;
    let foreign_keys = foreign_keys::inspect(
        connection, replacements, before, desired, prune, rebuilt_partitions,
    )
    .await?;
    let mut prepared = Vec::new();
    let mut tables: BTreeSet<_> = foreign_keys
        .iter()
        .flat_map(foreign_keys::Dependency::tables)
        .collect();
    if let Some(tree) = &partitions {
        tables.extend(tree.roots.iter().cloned());
    }
    let mut columns = BTreeMap::<String, Vec<String>>::new();
    for replacement in replacements {
        let mut plan = prepare_type_replacement(
            connection, replacement, before, desired, defaults, rebuilt_partitions,
        ).await?;
        tables.append(&mut plan.tables);
        for (table, assignments) in std::mem::take(&mut plan.columns) {
            columns.entry(table).or_default().extend(assignments);
        }
        prepared.push((replacement.schema, plan));
    }

    let mut steps = vec![select_schema(view_schema)];
    steps.extend(views.iter().rev().map(views::Dependency::detach));
    if !tables.is_empty() {
        steps.push(format!(
            "LOCK TABLE {} IN ACCESS EXCLUSIVE MODE",
            tables.into_iter().collect::<Vec<_>>().join(", ")
        ));
    }
    if let Some(tree) = &partitions {
        steps.push(tree.validate.clone());
    }
    steps.extend(foreign_keys.iter().map(foreign_keys::Dependency::detach));
    for (schema, replacement) in &prepared {
        if let Some(sql) = &replacement.validate {
            steps.push(select_schema(schema));
            steps.push(sql.clone());
        }
    }
    if let Some(tree) = &partitions {
        steps.extend(tree.stage.iter().cloned());
    }
    steps.extend(
        prepared
            .iter()
            .flat_map(|(_, replacement)| replacement.create.iter().cloned()),
    );
    steps.extend(
        prepared
            .iter()
            .flat_map(|(_, replacement)| replacement.drop_defaults.iter().cloned()),
    );
    // Rewrite a table's affected columns together. Its indexes and local
    // constraints are then rebuilt against all of the new column types.
    steps.extend(
        columns
            .into_iter()
            .map(|(table, assignments)| format!("ALTER TABLE {table} {}", assignments.join(", "))),
    );
    steps.extend(prepared.iter().flat_map(|(_, replacement)| replacement.restore_options.iter().cloned()));
    for (schema, replacement) in &prepared {
        if !replacement.restore_defaults.is_empty() {
            steps.push(select_schema(schema));
            steps.extend(replacement.restore_defaults.iter().cloned());
        }
    }
    // Refresh runs with the materialized view owner's privileges.
    steps.extend(
        prepared
            .iter()
            .flat_map(|(_, replacement)| replacement.restore_access.iter().cloned()),
    );
    if let Some(tree) = &partitions {
        steps.extend(tree.load.iter().cloned());
        steps.extend(tree.restore.iter().cloned());
    }
    steps.push(select_schema(view_schema));
    steps.extend(
        foreign_keys
            .iter()
            .flat_map(foreign_keys::Dependency::restore),
    );
    steps.extend(views.iter().flat_map(views::Dependency::restore));
    // Definitions still refer to the original native ENUM literals. Reparse
    // them and rename the labels before recomputing materialized rows.
    steps.extend(native_statements.values().flatten().cloned());
    steps.extend(views.iter().filter_map(views::Dependency::refresh_data));
    if let Some(tree) = &partitions {
        steps.extend(tree.cleanup.iter().cloned());
    }
    // RESTRICT also checks for dependencies outside the supported columns
    // and views, such as routines, domains and other constraints.
    steps.extend(
        prepared
            .into_iter()
            .map(|(_, replacement)| replacement.drop_old),
    );
    // Dependency retries must roll back the whole replacement. Retrying
    // only a DROP after running the later CREATE steps could target a
    // different object or mask the original dependency error.
    let commands = steps
        .iter()
        .map(|sql| format!("EXECUTE {};", literal(sql)))
        .collect::<Vec<_>>()
        .join("\n");
    Ok(ReplacementGroup {
        enums: replacements
            .iter()
            .map(|ty| (ty.schema.to_owned(), ty.name.to_owned()))
            .chain(native_statements.into_keys())
            .collect(),
        sql: format!("DO {}", literal(&format!("BEGIN {commands} END"))),
        partition_tables: partitions.map_or_else(BTreeMap::new, |tree| tree.projection),
    })
}
