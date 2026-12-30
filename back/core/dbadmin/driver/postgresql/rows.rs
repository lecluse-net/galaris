use std::collections::BTreeSet;

use futures_util::TryStreamExt;
use serde_json::{Map, Value};
use sqlx::PgConnection;

use super::sql::{ident, literal, qualified, valid_schema};
use crate::core::dbadmin::DbAdminError;

pub type Row = Map<String, Value>;

pub(in crate::core::dbadmin) async fn table_format(
    connection: &mut PgConnection,
    schema: &str,
    name: &str,
) -> Result<(String, RowFormat), DbAdminError> {
    if !valid_schema(schema) || name.is_empty() {
        return Err(DbAdminError::Message(
            "Specify a PostgreSQL table in a user schema",
        ));
    }
    let relation = qualified(schema, name);
    let exists: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT FROM pg_class c JOIN pg_namespace n ON n.oid = c.relnamespace
         WHERE n.nspname = $1 AND c.relname = $2 AND c.relkind IN ('r', 'p', 'f'))",
    )
    .bind(schema)
    .bind(name)
    .fetch_one(&mut *connection)
    .await?;
    if !exists {
        return Err(DbAdminError::Plan(format!(
            "Unknown PostgreSQL table {relation}"
        )));
    }
    let format = RowFormat::inspect(connection, &relation).await?;
    Ok((relation, format))
}

pub(in crate::core::dbadmin) async fn read_rows(
    connection: &mut PgConnection,
    statement: &str,
    params: &[&Row],
) -> Result<Vec<Row>, DbAdminError> {
    let mut rows = Vec::new();
    visit_rows(connection, statement, params, async |row| {
        rows.push(row);
        Ok(())
    })
    .await?;
    Ok(rows)
}

pub(in crate::core::dbadmin) async fn visit_rows(
    connection: &mut PgConnection,
    statement: &str,
    params: &[&Row],
    mut visit: impl AsyncFnMut(Row) -> Result<(), DbAdminError>,
) -> Result<(), DbAdminError> {
    let mut query = sqlx::query_scalar::<_, String>(sqlx::AssertSqlSafe(statement));
    for row in params {
        query = query.bind(encode_row(row)?);
    }
    let mut stream = query.fetch(connection);
    while let Some(encoded) = stream.try_next().await? {
        let row: Option<Row> = serde_json::from_str(&encoded)
            .map_err(|_| DbAdminError::Message("Invalid PostgreSQL result row"))?;
        let Some(mut row) = row else { continue };
        // Preserve the CLI's key order independently of serde_json features.
        row.sort_keys();
        row.values_mut().for_each(Value::sort_all_objects);
        visit(row).await?;
    }
    Ok(())
}

pub(in crate::core::dbadmin) async fn execute_row(
    connection: &mut PgConnection,
    statement: &str,
    row: Option<&Row>,
) -> Result<u64, DbAdminError> {
    let mut query = sqlx::query(sqlx::AssertSqlSafe(statement));
    if let Some(row) = row {
        query = query.bind(encode_row(row)?);
    }
    Ok(query.execute(connection).await?.rows_affected())
}

fn encode_row(row: &Row) -> Result<String, DbAdminError> {
    serde_json::to_string(row)
        .map_err(|_| DbAdminError::Message("Could not encode PostgreSQL row parameters"))
}

pub(in crate::core::dbadmin) struct RowFormat {
    pub columns: Vec<Column>,
}

#[derive(sqlx::FromRow)]
pub(in crate::core::dbadmin) struct Column {
    pub name: String,
    pub generated: bool,
    pub has_default: bool,
    pub sql_type: String,
    pub not_null: bool,
    pub json: bool,
    pub floating: bool,
    collation: Option<String>,
    array: bool,
}

impl RowFormat {
    pub async fn inspect(
        connection: &mut PgConnection,
        relation: &str,
    ) -> Result<Self, DbAdminError> {
        let columns = sqlx::query_as(
            "WITH RECURSIVE attribute_types (attname, generated, has_default, not_null, type_oid, collation_oid, sql_type) AS (
                SELECT a.attname, a.attgenerated <> '', a.atthasdef OR a.attidentity <> '',
                    a.attnotnull, a.atttypid, a.attcollation,
                    format_type(a.atttypid, a.atttypmod) FROM pg_attribute a
                WHERE a.attrelid = $1::text::regclass AND a.attnum > 0 AND NOT a.attisdropped
                UNION ALL
                SELECT a.attname, a.generated, a.has_default OR t.typdefault IS NOT NULL,
                    a.not_null OR t.typnotnull,
                    t.typbasetype, a.collation_oid, a.sql_type
                FROM attribute_types a JOIN pg_type t ON t.oid = a.type_oid WHERE t.typbasetype <> 0
            )
            SELECT a.attname::text AS name, a.generated, a.has_default OR t.typdefault IS NOT NULL AS has_default,
                a.sql_type, a.not_null, t.oid IN ('pg_catalog.json'::regtype, 'pg_catalog.jsonb'::regtype) AS json,
                t.oid IN ('pg_catalog.float4'::regtype, 'pg_catalog.float8'::regtype) AS floating,
                CASE WHEN c.oid IS NOT NULL THEN format('%I.%I', n.nspname, c.collname) END AS \"collation\",
                t.typsubscript = 'array_subscript_handler'::regproc AS array
            FROM attribute_types a JOIN pg_type t ON t.oid = a.type_oid
            LEFT JOIN pg_collation c ON c.oid = a.collation_oid
            LEFT JOIN pg_namespace n ON n.oid = c.collnamespace
            WHERE t.typbasetype = 0 ORDER BY a.attname COLLATE \"C\"",
        )
        .bind(relation)
        .fetch_all(connection)
        .await?;
        Ok(Self { columns })
    }

    pub fn column(&self, name: &str) -> Option<&Column> {
        self.columns.iter().find(|column| column.name == name)
    }

    pub fn record_input<'a>(
        &self,
        alias: &str,
        json: &str,
        columns: impl IntoIterator<Item = &'a str>,
    ) -> Result<String, DbAdminError> {
        let fields = self.record_fields(columns)?;
        let alias = ident(alias);
        if fields.is_empty() {
            // A filter without typed values still contributes one row
            // and keeps the bound JSON parameter in the same position.
            return Ok(format!("(SELECT {json}) AS {alias}"));
        }
        Ok(format!("jsonb_to_record({json}) AS {alias}({fields})"))
    }

    pub fn record_fields<'a>(
        &self,
        columns: impl IntoIterator<Item = &'a str>,
    ) -> Result<String, DbAdminError> {
        let fields = columns
            .into_iter()
            .map(|name| {
                let column = self.column(name).ok_or_else(|| {
                    DbAdminError::Plan(format!("Unknown PostgreSQL column {name}"))
                })?;
                let name = ident(&column.name);
                let sql_type = &column.sql_type;
                Ok(if let Some(collation) = &column.collation {
                    format!("{name} {sql_type} COLLATE {collation}")
                } else {
                    format!("{name} {sql_type}")
                })
            })
            .collect::<Result<Vec<_>, DbAdminError>>()?;
        Ok(fields.join(", "))
    }

    pub fn expression(&self, alias: &str) -> String {
        format!("({})::text", self.record(alias, |_| true))
    }

    pub fn sparse_expression(&self, alias: &str, row: &Row) -> String {
        format!(
            "({})::text",
            self.record(alias, |column| row.contains_key(&column.name))
        )
    }

    pub fn projection(&self, alias: &str, columns: &BTreeSet<String>, keys: &[String]) -> String {
        let keys = keys
            .iter()
            .map(|name| literal(name))
            .collect::<Vec<_>>()
            .join(", ");
        format!(
            "({}) - ARRAY[{keys}]::text[]",
            self.record(alias, |column| columns.contains(&column.name))
        )
    }

    fn record(&self, alias: &str, includes: impl Fn(&Column) -> bool) -> String {
        let alias = ident(alias);
        let mut record = format!("to_jsonb({alias}.*)");
        for column in self
            .columns
            .iter()
            .filter(|column| column.array && includes(column))
        {
            let value = format!("{alias}.{}", ident(&column.name));
            // PostgreSQL array output prefixes the dimensions when a lower
            // bound differs from 1. Its input function accepts the resulting
            // JSON string, while a JSON array can only represent the elements.
            record.push_str(&format!(
                " || CASE WHEN starts_with({value}::text, '[')
                    THEN jsonb_build_object({}, {value}::text) ELSE '{{}}'::jsonb END",
                literal(&column.name),
            ));
        }
        record
    }
}

pub(in crate::core::dbadmin) fn scalar_transform(query: &str, bddadmin_projection: bool) -> String {
    // A transform can return a different type from its destination column.
    // Resolve the actual result type, including domains, and evaluate it once.
    let empty = if bddadmin_projection {
        "CASE
            WHEN value IS NOT DISTINCT FROM NULL THEN true
            WHEN EXISTS (SELECT FROM base_type WHERE oid = 'pg_catalog.bool'::regtype)
                THEN value::text = 'false'
            WHEN EXISTS (SELECT FROM base_type WHERE oid = 'pg_catalog.bpchar'::regtype)
                THEN (to_jsonb(value) #>> '{}') IN ('', '0')
            ELSE coalesce(value::text IN ('', '0'), false)
         END"
    } else {
        "false"
    };
    format!(
        "WITH RECURSIVE result AS MATERIALIZED (SELECT ({query}) AS value),
          base_type (oid) AS (
            SELECT pg_typeof(value)::oid FROM result
            UNION ALL
            SELECT t.typbasetype FROM base_type b JOIN pg_type t ON t.oid = b.oid
            WHERE t.typbasetype <> 0
          )
          SELECT coalesce(
            CASE WHEN starts_with(value::text, '[') AND EXISTS (
              SELECT FROM base_type b JOIN pg_type t ON t.oid = b.oid
              WHERE t.typbasetype = 0 AND t.typsubscript = 'array_subscript_handler'::regproc
            ) THEN to_jsonb(value::text) ELSE to_jsonb(value) END::text,
            'null'
          ), {empty} FROM result"
    )
}

pub(in crate::core::dbadmin) fn is_scalar_select(query: &str) -> bool {
    query
        .split_whitespace()
        .next()
        .is_some_and(|word| word.eq_ignore_ascii_case("SELECT"))
}

pub(in crate::core::dbadmin) fn row_transform_expression(
    query: &str,
) -> Result<String, DbAdminError> {
    if !is_scalar_select(query) {
        return Err(DbAdminError::Message(
            "PostgreSQL row transformation requires a scalar SELECT",
        ));
    }
    Ok(format!("NULLIF(({query}\n)::jsonb, 'null'::jsonb)"))
}

pub(in crate::core::dbadmin) async fn transform_row(
    connection: &mut PgConnection,
    row: &Row,
    expression: &str,
) -> Result<Option<Row>, DbAdminError> {
    let transformed: Option<sqlx::types::Json<Row>> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        "SELECT {expression} FROM (SELECT $1::text::jsonb AS row) AS input",
    )))
    .bind(encode_row(row)?)
    .fetch_one(connection)
    .await?;
    Ok(transformed.map(|sqlx::types::Json(row)| row))
}

pub(in crate::core::dbadmin) async fn transform_rows(
    connection: &mut PgConnection,
    rows: &[Row],
    query: &str,
) -> Result<Vec<Row>, DbAdminError> {
    let expression = row_transform_expression(query)?;
    let rows = serde_json::to_string(rows)
        .map_err(|_| DbAdminError::Message("Could not encode PostgreSQL transform input"))?;
    let transformed: Vec<Option<sqlx::types::Json<Row>>> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        "SELECT {expression}
         FROM jsonb_array_elements($1::text::jsonb) WITH ORDINALITY AS input(row, position)
         ORDER BY input.position",
    )))
    .bind(rows)
    .fetch_all(connection)
    .await?;
    Ok(transformed
        .into_iter()
        .flatten()
        .map(|sqlx::types::Json(row)| row)
        .collect())
}

#[derive(sqlx::FromRow)]
pub(in crate::core::dbadmin) struct ValueFormat {
    date_style: String,
    interval_style: String,
    extra_float_digits: String,
    array_nulls: String,
}

impl ValueFormat {
    pub async fn use_portable_settings(
        connection: &mut PgConnection,
    ) -> Result<Self, DbAdminError> {
        let previous: Self = sqlx::query_as(
            "SELECT current_setting('DateStyle') AS date_style,
                current_setting('IntervalStyle') AS interval_style,
                current_setting('extra_float_digits') AS extra_float_digits,
                current_setting('array_nulls') AS array_nulls",
        )
        .fetch_one(&mut *connection)
        .await?;
        // ISO keeps output portable while preserving the original order used
        // to parse localized input strings.
        let order = previous
            .date_style
            .split_once(',')
            .map_or("YMD", |(_, order)| order.trim());
        set_value_format(connection, &format!("ISO, {order}"), "postgres", "3", "on").await?;
        Ok(previous)
    }

    pub async fn restore(self, connection: &mut PgConnection) -> Result<(), DbAdminError> {
        set_value_format(
            connection,
            &self.date_style,
            &self.interval_style,
            &self.extra_float_digits,
            &self.array_nulls,
        )
        .await
    }
}

async fn set_value_format(
    connection: &mut PgConnection,
    date_style: &str,
    interval_style: &str,
    extra_float_digits: &str,
    array_nulls: &str,
) -> Result<(), DbAdminError> {
    sqlx::query(
        "SELECT set_config('DateStyle', $1, true), set_config('IntervalStyle', $2, true),
            set_config('extra_float_digits', $3, true), set_config('array_nulls', $4, true)",
    )
    .bind(date_style)
    .bind(interval_style)
    .bind(extra_float_digits)
    .bind(array_nulls)
    .execute(connection)
    .await?;
    Ok(())
}
