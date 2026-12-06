use sqlx::PgConnection;

use super::sql::{qualified, valid_schema};
use crate::core::dbadmin::DbAdminError;

const BINDINGS: &str = include_str!("sequence_bindings.sql");

#[derive(sqlx::FromRow)]
pub(in crate::core::dbadmin) struct SequenceBinding {
    pub schema: String,
    pub name: String,
    pub table_schema: String,
    pub table_name: String,
    pub column: String,
    pub increment: i64,
    pub minimum: i64,
    pub maximum: i64,
}

pub async fn next_sequence_value(
    connection: &mut PgConnection,
    schema: &str,
    name: &str,
) -> Result<i64, DbAdminError> {
    if !valid_schema(schema) || name.is_empty() {
        return Err(DbAdminError::Message("Specify a sequence in a user schema"));
    }
    Ok(
        sqlx::query_scalar("SELECT pg_catalog.nextval($1::text::pg_catalog.regclass)")
            .bind(qualified(schema, name))
            .fetch_one(connection)
            .await?,
    )
}

pub(in crate::core::dbadmin) async fn restore_sequence_value(
    connection: &mut PgConnection,
    name: &str,
    value: i64,
    called: bool,
) -> Result<(), DbAdminError> {
    let (oid, owner): (i64, Option<String>) = sqlx::query_as(
        "WITH requested AS (SELECT pg_catalog.parse_ident($1) AS parts)
         SELECT c.oid::bigint, CASE WHEN NOT pg_catalog.has_sequence_privilege(c.oid, 'UPDATE')
            THEN pg_catalog.pg_get_userbyid(c.relowner)::text END
         FROM requested
         JOIN pg_catalog.pg_namespace n ON n.nspname = requested.parts[1]
         JOIN pg_catalog.pg_class c ON c.relnamespace = n.oid AND c.relname = requested.parts[2]
         WHERE c.relkind = 'S'",
    )
    .bind(name)
    .fetch_one(&mut *connection)
    .await?;
    super::with_local_role(connection, owner.as_deref(), async |connection| {
        sqlx::query("SELECT pg_catalog.setval($1::bigint::oid::regclass, $2, $3)")
            .bind(oid)
            .bind(value)
            .bind(called)
            .execute(connection)
            .await
    })
    .await?;
    Ok(())
}

pub(in crate::core::dbadmin) async fn sequence_bindings(
    connection: &mut PgConnection,
    schemas: &[String],
    sequences: &[String],
    tables: &[String],
) -> Result<Vec<SequenceBinding>, DbAdminError> {
    Ok(sqlx::query_as(BINDINGS)
        .bind(schemas)
        .bind(sequences)
        .bind(tables)
        .bind("id")
        .fetch_all(connection)
        .await?)
}

pub(in crate::core::dbadmin) async fn next_legacy_sequence_value(
    connection: &mut PgConnection,
    schema: &str,
    table: &str,
    column: &str,
) -> Result<Option<i64>, DbAdminError> {
    let sequence = qualified(schema, &format!("{table}_id_seq"));
    let relation = qualified(schema, table);
    // Reuse the maintenance bindings and reject other columns' defaults
    // even when this column owns the conventional sequence.
    Ok(sqlx::query_scalar(&format!(
        "SELECT pg_catalog.nextval(pg_catalog.format('%I.%I', binding.schema, binding.name)::regclass)
         FROM ({BINDINGS}) AS binding
         WHERE (binding.table_schema, binding.table_name, binding.column) = ($5, $6, $4)
           AND NOT binding.shared"
    ))
    .bind(Vec::<String>::new())
    .bind([sequence])
    .bind([relation])
    .bind(column)
    .bind(schema)
    .bind(table)
    .fetch_optional(connection)
    .await?)
}
