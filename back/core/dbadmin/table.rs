use std::collections::{BTreeMap, BTreeSet};

use serde::Deserialize;
use serde_json::Value;
use sqlx::{Connection, PgConnection};

use super::{
    DbAdminError, LOCK_KEY,
    ddl::{ident, search_path},
    driver::postgresql::{
        Row, RowFormat, ValueFormat, is_scalar_select, read_rows, table_format, visit_rows,
    },
};

mod audit;
mod load;
mod query;

pub use audit::WriteMetadata;
use query::{Condition, custom_source, filter_query};

pub struct Table<'a> {
    pub writes: super::Writes,
    pub schema: &'a str,
    pub name: &'a str,
}

pub enum Command {
    Select(Selection),
    Insert(Row, WriteMetadata),
    Update(Update, WriteMetadata),
    Delete(Filter),
    Truncate { restart_identity: bool },
}

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Selection {
    #[serde(rename = "where")]
    filter: Row,
    #[serde(default)]
    filter_transformers: BTreeMap<String, String>,
    condition: Option<Condition>,
    custom_select: Option<String>,
    query_parameters: Option<Row>,
    order_by: Vec<SortColumn>,
    limit: Option<u32>,
    offset: u32,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RowTransform {
    row_transform: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SortColumn {
    column: String,
    #[serde(default)]
    descending: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Update {
    values: Row,
    #[serde(rename = "where")]
    filter: Option<Row>,
    #[serde(default)]
    filter_transformers: BTreeMap<String, String>,
    condition: Option<Condition>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Filter {
    #[serde(rename = "where")]
    filter: Option<Row>,
    #[serde(default)]
    filter_transformers: BTreeMap<String, String>,
    condition: Option<Condition>,
}

impl Table<'_> {
    pub async fn run(
        &self,
        connection: &mut PgConnection,
        command: Command,
    ) -> Result<Vec<Row>, DbAdminError> {
        let mut rows = Vec::new();
        self.run_with_rows(connection, command, None, &[], async |row| {
            rows.push(row);
            Ok(())
        })
        .await?;
        Ok(rows)
    }

    pub async fn select_one(
        &self,
        connection: &mut PgConnection,
        mut options: Selection,
    ) -> Result<Option<Row>, DbAdminError> {
        options.limit = Some(options.limit.unwrap_or(1).min(1));
        let mut row = None;
        self.select_each(connection, options, None, async |selected| {
            row = Some(selected);
            Ok(())
        })
        .await?;
        Ok(row)
    }

    pub async fn select_keyed(
        &self,
        connection: &mut PgConnection,
        options: Selection,
        columns: &[&str],
    ) -> Result<BTreeMap<String, Row>, DbAdminError> {
        if columns.is_empty() || columns.iter().collect::<BTreeSet<_>>().len() != columns.len() {
            return Err(DbAdminError::Message(
                "Table result key requires one or more distinct columns",
            ));
        }
        let mut rows = BTreeMap::new();
        self.run_with_rows(
            connection,
            Command::Select(options),
            None,
            columns,
            async |row| {
                let values = columns
                    .iter()
                    .map(|column| {
                        row.get(*column).ok_or(DbAdminError::Message(
                            "Table result key is missing a column",
                        ))
                    })
                    .collect::<Result<Vec<_>, _>>()?;
                let encoded = match values.as_slice() {
                    [value] => serde_json::to_string(value),
                    _ => serde_json::to_string(&values),
                }
                .map_err(|_| DbAdminError::Message("Could not encode the table result key"))?;
                if rows.insert(encoded, row).is_some() {
                    return Err(DbAdminError::Message(
                        "Table selection contains a duplicate result key",
                    ));
                }
                Ok(())
            },
        )
        .await?;
        Ok(rows)
    }

    pub async fn select_each(
        &self,
        connection: &mut PgConnection,
        options: Selection,
        transform: Option<&RowTransform>,
        visit: impl AsyncFnMut(Row) -> Result<(), DbAdminError>,
    ) -> Result<(), DbAdminError> {
        self.run_with_rows(connection, Command::Select(options), transform, &[], visit)
            .await
    }

    async fn run_with_rows(
        &self,
        connection: &mut PgConnection,
        command: Command,
        transform: Option<&RowTransform>,
        result_key: &[&str],
        mut visit: impl AsyncFnMut(Row) -> Result<(), DbAdminError>,
    ) -> Result<(), DbAdminError> {
        let mut transaction = connection.begin().await?;
        if matches!(command, Command::Select(_)) {
            sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ, READ ONLY")
                .execute(&mut *transaction)
                .await?;
        } else {
            sqlx::query("SELECT pg_advisory_xact_lock($1)")
                .bind(LOCK_KEY)
                .execute(&mut *transaction)
                .await?;
        }
        search_path(&mut transaction, self.schema).await?;
        let (relation, format) = table_format(&mut transaction, self.schema, self.name).await?;
        let settings = ValueFormat::use_portable_settings(&mut transaction).await?;
        let output = format.expression("target");
        let writes = !matches!(command, Command::Select(_));
        let truncates = matches!(command, Command::Truncate { .. });
        let rows = match command {
            Command::Select(options) => {
                for column in result_key {
                    validate_column(&format, column, false)?;
                }
                let output = if let Some(transform) = transform {
                    use super::driver::postgresql::row_transform_expression;
                    let expression = row_transform_expression(&transform.row_transform)?;
                    // This output expression isn't part of the filter or sort.
                    // PostgreSQL evaluates it only for selected rows.
                    format!(
                        "(SELECT coalesce({expression}::text, 'null')
                         FROM (SELECT {output}::jsonb AS row) AS input)"
                    )
                } else {
                    output
                };
                let mut filter = filter_query(
                    &format,
                    &options.filter,
                    &options.filter_transformers,
                    options.condition.as_ref(),
                    1,
                )?;
                let source = if let Some(query) = options.custom_select {
                    filter.parameters.insert(
                        "query".into(),
                        Value::Object(options.query_parameters.unwrap_or_default()),
                    );
                    custom_source(&mut transaction, &format, &query).await?
                } else {
                    if options.query_parameters.is_some() {
                        return Err(DbAdminError::Message(
                            "Table query_parameters requires custom_select",
                        ));
                    }
                    relation
                };
                let mut ordering = Vec::new();
                for sort in options.order_by {
                    validate_column(&format, &sort.column, false)?;
                    let direction = if sort.descending { "DESC" } else { "ASC" };
                    ordering.push(format!("target.{} {direction}", ident(&sort.column)));
                }
                let order = if ordering.is_empty() {
                    String::new()
                } else {
                    format!(" ORDER BY {}", ordering.join(", "))
                };
                let limit = options
                    .limit
                    .map_or_else(|| "ALL".into(), |limit| limit.to_string());
                let offset = options.offset;
                let predicate = filter.predicate;
                let sql = format!(
                    "SELECT {output} FROM {source} AS target
                     WHERE {predicate}{order} LIMIT {limit} OFFSET {offset}"
                );
                visit_rows(&mut transaction, &sql, &[&filter.parameters], &mut visit).await?;
                Vec::new()
            }
            Command::Insert(mut values, metadata) => {
                metadata
                    .prepare_insert(&mut transaction, self, &format, &mut values)
                    .await?;
                let sql = insert_statement(&relation, &format, &values, &metadata.transformers)?;
                let parameters = [&values];
                let parameters = if values.is_empty() {
                    &[][..]
                } else {
                    &parameters[..]
                };
                read_rows(
                    &mut transaction,
                    &format!("{sql} RETURNING {output}"),
                    parameters,
                )
                .await?
            }
            Command::Update(mut update, metadata) => {
                metadata
                    .apply(&mut transaction, &format, &mut update.values, false)
                    .await?;
                let fields = write_fields(&format, &update.values, &metadata.transformers)?;
                if fields.names.is_empty() {
                    return Err(DbAdminError::Message(
                        "Specify at least one column to update",
                    ));
                }
                let assignments = fields
                    .names
                    .iter()
                    .zip(&fields.values)
                    .map(|(column, value)| format!("{column} = {value}"))
                    .collect::<Vec<_>>()
                    .join(", ");
                let filter = mutation_filter(
                    &format,
                    update.filter.as_ref(),
                    &update.filter_transformers,
                    update.condition.as_ref(),
                    2,
                )?;
                let types = fields.types;
                let predicate = filter.predicate;
                let sql = format!(
                    "UPDATE {relation} AS target SET {assignments}
                     FROM jsonb_to_record($1::text::jsonb) AS incoming({types})
                     WHERE {predicate} RETURNING {output}"
                );
                read_rows(
                    &mut transaction,
                    &sql,
                    &[&update.values, &filter.parameters],
                )
                .await?
            }
            Command::Delete(options) => {
                let filter = mutation_filter(
                    &format,
                    options.filter.as_ref(),
                    &options.filter_transformers,
                    options.condition.as_ref(),
                    1,
                )?;
                let predicate = filter.predicate;
                let sql = format!(
                    "DELETE FROM {relation} AS target
                     WHERE {predicate} RETURNING {output}"
                );
                read_rows(&mut transaction, &sql, &[&filter.parameters]).await?
            }
            Command::Truncate { restart_identity } => {
                let identity = if restart_identity {
                    "RESTART"
                } else {
                    "CONTINUE"
                };
                sqlx::query(sqlx::AssertSqlSafe(format!(
                    "TRUNCATE TABLE {relation} {identity} IDENTITY RESTRICT"
                )))
                .execute(&mut *transaction)
                .await?;
                Vec::new()
            }
        };
        settings.restore(&mut transaction).await?;
        if self.schema == "public" && writes && (truncates || !rows.is_empty()) {
            // CLI mutations can cascade beyond the selected relation.
            self.writes.stage(&mut transaction).await?;
        }
        transaction.commit().await?;
        // Publish rows produced by writes only after the transaction commits.
        for row in rows {
            visit(row).await?;
        }
        Ok(())
    }
}

fn validate_column<'a>(
    format: &'a RowFormat,
    name: &str,
    writable: bool,
) -> Result<&'a str, DbAdminError> {
    let column = format.columns.iter().find(|column| column.name == name);
    match column {
        Some(column) if writable && column.generated => Err(DbAdminError::Plan(format!(
            "PostgreSQL column {name} is generated"
        ))),
        Some(column) => Ok(column.sql_type.as_str()),
        None => Err(DbAdminError::Plan(format!(
            "Unknown PostgreSQL column {name}"
        ))),
    }
}

struct WriteFields {
    names: Vec<String>,
    types: String,
    values: Vec<String>,
}

fn write_fields(
    format: &RowFormat,
    row: &Row,
    transformers: &BTreeMap<String, String>,
) -> Result<WriteFields, DbAdminError> {
    for (column, query) in transformers {
        validate_column(format, column, true)?;
        if !is_scalar_select(query) {
            return Err(DbAdminError::Plan(format!(
                "Table transformer for {column} requires a scalar SELECT"
            )));
        }
    }
    let mut names = Vec::with_capacity(row.len());
    let mut types = Vec::with_capacity(row.len());
    let mut values = Vec::with_capacity(row.len());
    for name in row.keys() {
        let sql_type = validate_column(format, name, true)?;
        let column = ident(name);
        let value = format!("incoming.{column}");
        if let Some(query) = transformers.get(name) {
            // External values can be incompatible with the destination type
            // until the transformer runs. Keep them bound as text.
            types.push(format!("{column} text"));
            values.push(format!(
                "({})::{sql_type}",
                scalar_column_lookup(query, &value)
            ));
        } else {
            types.push(format!("{column} {sql_type}"));
            values.push(value);
        }
        names.push(column);
    }
    Ok(WriteFields {
        names,
        types: types.join(", "),
        values,
    })
}

fn scalar_column_lookup(query: &str, value: &str) -> String {
    format!("SELECT ({query}\n) FROM (VALUES ({value})) AS input(value)")
}

fn insert_statement(
    relation: &str,
    format: &RowFormat,
    row: &Row,
    transformers: &BTreeMap<String, String>,
) -> Result<String, DbAdminError> {
    let fields = write_fields(format, row, transformers)?;
    if fields.names.is_empty() {
        return Ok(format!("INSERT INTO {relation} AS target DEFAULT VALUES"));
    }
    let columns = fields.names.join(", ");
    let values = fields.values.join(", ");
    let types = fields.types;
    Ok(format!(
        "INSERT INTO {relation} AS target ({columns}) OVERRIDING SYSTEM VALUE
         SELECT {values} FROM jsonb_to_record($1::text::jsonb) AS incoming({types})"
    ))
}

fn mutation_filter(
    format: &RowFormat,
    simple: Option<&Row>,
    transformers: &BTreeMap<String, String>,
    condition: Option<&Condition>,
    parameter: usize,
) -> Result<query::FilterQuery, DbAdminError> {
    if simple.is_none() && condition.is_none() {
        return Err(DbAdminError::Message(
            "Table update and delete require where or condition",
        ));
    }
    filter_query(
        format,
        simple.unwrap_or(&Row::new()),
        transformers,
        condition,
        parameter,
    )
}
