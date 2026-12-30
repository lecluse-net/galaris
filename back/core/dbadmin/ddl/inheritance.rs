use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};
use sqlx::PgConnection;

use super::{Column, Ddl, Kind, Object, Table, qualified, valid_schema};
use crate::core::dbadmin::DbAdminError;

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ColumnOrigin {
    pub parents: i16,
    pub local: bool,
}

impl Default for ColumnOrigin {
    fn default() -> Self {
        Self {
            parents: 0,
            local: true,
        }
    }
}

impl ColumnOrigin {
    pub fn is_local(&self) -> bool {
        *self == Self::default()
    }
}

pub fn valid(schema: &str, name: &str, table: &Table) -> bool {
    (table.inherits.is_empty() || table.partition.is_none())
        && table.inherits.iter().collect::<BTreeSet<_>>().len() == table.inherits.len()
        && table.inherits.iter().all(|(parent_schema, parent)| {
            valid_schema(parent_schema)
                && !parent.is_empty()
                && (schema != parent_schema || name != parent)
        })
        && table.columns.iter().all(|column| {
            let origin = &column.inheritance;
            (origin.parents > 0 || origin.is_local())
                && usize::try_from(origin.parents)
                    .is_ok_and(|parents| parents <= table.inherits.len())
        })
}

pub fn clause(table: &Table) -> String {
    if table.inherits.is_empty() {
        return String::new();
    }
    let parents = table
        .inherits
        .iter()
        .map(|(schema, name)| qualified(schema, name))
        .collect::<Vec<_>>()
        .join(", ");
    format!(" INHERITS ({parents})")
}

pub fn inline_check(table: &Table, object: &Object) -> bool {
    !table.inherits.is_empty()
        && object.kind == Kind::CheckConstraint
        && !object
            .definition
            .to_ascii_uppercase()
            .ends_with(" NOT VALID")
}

pub fn verified(current: &Ddl, desired: &Ddl) -> Result<(), DbAdminError> {
    for (schema, contents) in &desired.schemas {
        for (name, expected) in &contents.tables {
            let Some(actual) = current
                .schemas
                .get(schema)
                .and_then(|contents| contents.tables.get(name))
            else {
                continue;
            };
            if expected.inherits.is_empty() && actual.inherits.is_empty() {
                continue;
            }
            let actual_columns = columns(actual);
            let expected_columns = columns(expected);
            if actual.inherits != expected.inherits
                || actual_columns.len() != expected_columns.len()
                || expected_columns.iter().any(|(name, wanted)| {
                    !actual_columns.get(name).is_some_and(|live| live.same_catalogue_definition(wanted))
                })
            {
                return Err(DbAdminError::Plan(format!(
                    "Inherited column definitions did not converge: {}",
                    qualified(schema, name)
                )));
            }
        }
    }
    Ok(())
}

fn columns(table: &Table) -> BTreeMap<&str, &Column> {
    table
        .columns
        .iter()
        .map(|column| (column.name.as_str(), column))
        .collect()
}

/// A recursive operation on a parent must account for every affected child,
/// including relations omitted by a filter or in another schema.
pub async fn protect(
    connection: &mut PgConnection,
    schema: &str,
    table: &str,
    scope: &BTreeSet<(String, String)>,
) -> Result<(), DbAdminError> {
    protect_tree(connection, schema, table, scope, false)
        .await
        .map(|_| ())
}

pub(super) async fn protect_constraint_validation(
    connection: &mut PgConnection,
    schema: &str,
    table: &str,
    scope: &BTreeSet<(String, String)>,
) -> Result<(), DbAdminError> {
    protect_tree(connection, schema, table, scope, true)
        .await
        .map(|_| ())
}

pub(super) async fn protect_generation_drop(
    connection: &mut PgConnection,
    schema: &str,
    table: &str,
    column: &str,
    scope: &BTreeSet<(String, String)>,
) -> Result<(), DbAdminError> {
    let descendants = protect_tree(connection, schema, table, scope, true).await?;
    let affected = std::iter::once(qualified(schema, table))
        .chain(
            descendants
                .iter()
                .map(|(schema, name)| qualified(schema, name)),
        )
        .collect::<Vec<_>>();
    // PostgreSQL 17 also drops the expression on multiply inherited children
    // when a single parent changes. Keep the remaining declarations valid
    // and restorable by requiring all their generated parents in the plan.
    let parents: Vec<(String, String)> = sqlx::query_as(
        "SELECT DISTINCT n.nspname::text, c.relname::text
         FROM pg_catalog.pg_inherits i
         JOIN pg_catalog.pg_class c ON c.oid = i.inhparent
         JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace
         JOIN pg_catalog.pg_attribute a ON a.attrelid = c.oid AND a.attname = $2
           AND a.attgenerated <> '' AND NOT a.attisdropped
         WHERE i.inhrelid IN (SELECT pg_catalog.to_regclass(name)::oid FROM unnest($1::text[]) AS names(name))
         ORDER BY 1, 2",
    )
    .bind(affected)
    .bind(column)
    .fetch_all(connection)
    .await?;
    if let Some((parent_schema, parent)) = parents.iter().find(|parent| !scope.contains(*parent)) {
        return Err(DbAdminError::Plan(format!(
            "Generated parent {} is outside the DDL scope of {}.{}",
            qualified(parent_schema, parent),
            qualified(schema, table),
            super::ident(column),
        )));
    }
    Ok(())
}

async fn protect_tree(
    connection: &mut PgConnection,
    schema: &str,
    table: &str,
    scope: &BTreeSet<(String, String)>,
    include_partitions: bool,
) -> Result<BTreeSet<(String, String)>, DbAdminError> {
    let parent = qualified(schema, table);
    if !sqlx::query_scalar("SELECT to_regclass($1) IS NOT NULL")
        .bind(&parent)
        .fetch_one(&mut *connection)
        .await?
    {
        return Ok(BTreeSet::new());
    }
    // The following ALTER already needs this lock. Hold it before inspecting
    // the links so a concurrent INHERIT cannot extend the operation's scope.
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "LOCK TABLE ONLY {parent} IN ACCESS EXCLUSIVE MODE"
    )))
    .execute(&mut *connection)
    .await?;
    let mut locked = BTreeSet::new();
    loop {
        let descendants: Vec<(String, String)> = sqlx::query_as(
            "WITH RECURSIVE tree AS (
             SELECT $1::text::regclass::oid AS oid
             UNION
             SELECT i.inhrelid FROM tree JOIN pg_inherits i ON i.inhparent = tree.oid
             JOIN pg_class c ON c.oid = i.inhrelid WHERE $2 OR NOT c.relispartition
         )
         SELECT n.nspname::text, c.relname::text FROM tree
         JOIN pg_class c USING (oid) JOIN pg_namespace n ON n.oid = c.relnamespace
         WHERE tree.oid <> $1::text::regclass::oid ORDER BY 1, 2",
        )
        .bind(&parent)
        .bind(include_partitions)
        .fetch_all(&mut *connection)
        .await?;
        let previous_count = locked.len();
        for descendant in descendants {
            if !scope.contains(&descendant) {
                return Err(DbAdminError::Plan(format!(
                    "Inherited table {} is outside the DDL scope of {parent}",
                    qualified(&descendant.0, &descendant.1)
                )));
            }
            if locked.insert(descendant.clone()) {
                // Pin each intermediate parent before rechecking the tree.
                let child = qualified(&descendant.0, &descendant.1);
                sqlx::query(sqlx::AssertSqlSafe(format!("LOCK TABLE ONLY {child} IN ACCESS EXCLUSIVE MODE")))
                    .execute(&mut *connection)
                    .await?;
            }
        }
        if locked.len() == previous_count {
            return Ok(locked);
        }
    }
}
