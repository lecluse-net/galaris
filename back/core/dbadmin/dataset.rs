mod export_projection;
pub mod sources;

use std::{
    collections::{BTreeMap, BTreeSet, btree_map::Entry},
    future::poll_fn,
};

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use sqlx::{Column, Connection, Either, Executor, SqlSafeStr, Statement, PgConnection, Row as _};
use uuid::Uuid;

use super::{
    DbAdminError, LOCK_KEY,
    ddl::{ident, search_path},
    driver::postgresql::{
        RowFormat, ValueFormat, next_legacy_sequence_value, scalar_transform, transform_rows,
    },
};

type Row = Map<String, Value>;

const BDDADMIN_FLOAT_TOLERANCE: f64 = 1e-10;

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Dataset {
    schema: String,
    table: String,
    key: Vec<String>,
    rows: Vec<Row>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    id_column: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    legacy_sequence: Option<LegacySequence>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    import: Option<Import>,
    #[serde(default)]
    filter: Row,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    custom_select: Option<String>,
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    compare_columns: BTreeSet<String>,
    #[serde(default, skip_serializing_if = "is_false")]
    bddadmin_float_tolerance: bool,
    #[serde(default = "enabled")]
    insert: bool,
    #[serde(default = "enabled")]
    update: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    return_insert_data: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    events: Option<EventOptions>,
    #[serde(default)]
    removal: Removal,
    #[serde(default)]
    update_columns: BTreeSet<String>,
    #[serde(default)]
    ignore_columns: BTreeSet<String>,
    #[serde(default)]
    update_only_null: BTreeSet<String>,
    history: Option<History>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    transformers: BTreeMap<String, String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct LegacySequence {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    column: Option<String>,
}

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ExportOptions {
    id_column: Option<String>,
    filter: Row,
    custom_select: Option<String>,
    compare_columns: BTreeSet<String>,
    omit_columns: BTreeSet<String>,
    archived_at: Option<String>,
    bddadmin_projection: bool,
    transformers: BTreeMap<String, String>,
    row_transform: Option<String>,
}

struct Transformations<'a> {
    queries: &'a BTreeMap<String, String>,
    cache: BTreeMap<(&'a str, String), (Value, bool)>,
}

impl<'a> Transformations<'a> {
    fn new(
        queries: &'a BTreeMap<String, String>,
        columns: &BTreeSet<String>,
    ) -> Result<Self, DbAdminError> {
        for (column, query) in queries {
            if !columns.contains(column)
                || !query
                    .split_whitespace()
                    .next()
                    .is_some_and(|word| word.eq_ignore_ascii_case("SELECT"))
            {
                return Err(DbAdminError::Plan(format!(
                    "Dataset transformer for {column} requires a known column and a scalar SELECT"
                )));
            }
        }
        Ok(Self {
            queries,
            cache: BTreeMap::new(),
        })
    }

    async fn apply(
        &mut self,
        connection: &mut PgConnection,
        row: &mut Row,
    ) -> Result<(), DbAdminError> {
        self.apply_to_row(connection, row, None).await.map(|_| ())
    }

    async fn apply_to_row(
        &mut self,
        connection: &mut PgConnection,
        row: &mut Row,
        projection: Option<&RowFormat>,
    ) -> Result<bool, DbAdminError> {
        let mut keep = true;
        for (column, query) in self.queries {
            let Some(input) = row.get_mut(column).filter(|value| !value.is_null()) else {
                continue;
            };
            let projected_column = projection.and_then(|format| format.column(column));
            if projected_column.is_some_and(|column| !column.json)
                && export_projection::empty_scalar(input)
            {
                continue;
            }
            let key = (column.as_str(), input.to_string());
            let (value, empty) = match self.cache.entry(key) {
                Entry::Occupied(entry) => entry.into_mut(),
                Entry::Vacant(entry) => {
                    // A PostgreSQL scalar subquery rejects ambiguous results. Bind the
                    // source value separately so quotes and other data remain literal.
                    let parameter = if projected_column.is_some_and(|column| column.json) {
                        &entry.key().1
                    } else {
                        input.as_str().unwrap_or(&entry.key().1)
                    };
                    let (value, empty): (String, bool) =
                        sqlx::query_as(sqlx::AssertSqlSafe(scalar_transform(query, projection.is_some())))
                            .bind(parameter)
                            .fetch_one(&mut *connection)
                            .await
                            .map_err(|error| {
                                DbAdminError::Plan(format!(
                                    "Dataset transformer for {column} failed: {}",
                                    DbAdminError::from(error)
                                ))
                            })?;
                    let value = serde_json::from_str(&value).map_err(|_| {
                        DbAdminError::Message("Invalid result from a dataset transformer")
                    })?;
                    entry.insert((value, empty))
                }
            };
            if *empty && projected_column.is_some_and(|column| column.not_null) {
                keep = false;
            }
            *input = value.clone();
        }
        Ok(keep)
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "kebab-case")]
enum Removal {
    #[default]
    Preserve,
    Delete,
    Archive,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct History {
    archived_at: String,
    archived_by: Option<String>,
    created_at: Option<String>,
    created_by: Option<String>,
    updated_at: Option<String>,
    updated_by: Option<String>,
    actor: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    timestamp: Option<String>,
    #[serde(default = "enabled")]
    restore: bool,
}

impl History {
    fn columns(&self) -> impl Iterator<Item = &String> {
        [
            Some(&self.archived_at),
            self.archived_by.as_ref(),
            self.created_at.as_ref(),
            self.created_by.as_ref(),
            self.updated_at.as_ref(),
            self.updated_by.as_ref(),
        ]
        .into_iter()
        .flatten()
    }

    fn set(row: &mut Row, field: Option<&String>, value: &Value) {
        if let Some(field) = field {
            row.insert(field.clone(), value.clone());
        }
    }

    fn audit_insert(&self, row: &mut Row, now: &Value) {
        let actor = self.actor.as_ref().unwrap_or(&Value::Null);
        for (field, value) in [
            (self.created_at.as_ref(), now),
            (self.created_by.as_ref(), actor),
            (self.updated_at.as_ref(), now),
            (self.updated_by.as_ref(), actor),
        ] {
            if let Some(field) = field {
                row.entry(field.clone()).or_insert_with(|| value.clone());
            }
        }
    }

    fn audit_update(&self, row: &mut Row, now: &Value) {
        Self::set(row, self.updated_at.as_ref(), now);
        Self::set(
            row,
            self.updated_by.as_ref(),
            self.actor.as_ref().unwrap_or(&Value::Null),
        );
    }

    fn archive(&self, row: &mut Row, at: &Value, by: &Value) {
        Self::set(row, Some(&self.archived_at), at);
        Self::set(row, self.archived_by.as_ref(), by);
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Import {
    id: i64,
    #[serde(default = "source_id_column")]
    column: String,
    #[serde(default = "source_code_column")]
    code_column: String,
}

fn source_id_column() -> String {
    "source_id".into()
}

fn source_code_column() -> String {
    "source_code".into()
}

fn enabled() -> bool {
    true
}

fn is_false(value: &bool) -> bool {
    !value
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
struct EventOptions {
    report: bool,
    channel: Option<String>,
    include_data: bool,
    include_unchanged: bool,
}

#[derive(Clone, Copy, Debug, Serialize)]
#[serde(rename_all = "snake_case")]
enum RowAction {
    Same,
    Insert,
    Update,
    Delete,
    Archive,
    Restore,
}

#[derive(Debug, Serialize)]
struct MergeEvent {
    schema: String,
    table: String,
    merge_id: String,
    position: usize,
    total: usize,
    actions: &'static [RowAction],
    key: Row,
    #[serde(skip_serializing_if = "Option::is_none")]
    data: Option<Row>,
}

#[derive(Debug, Default, Serialize)]
pub struct Summary {
    insert: usize,
    update: usize,
    delete: usize,
    archive: usize,
    restore: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    insert_data: Option<Vec<Row>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    events: Option<Vec<MergeEvent>>,
}

enum UpdateKind {
    Update,
    Archive,
    Restore,
    UpdateAndRestore,
}

enum Change {
    Insert(Row),
    Update(Row, Row, UpdateKind),
    Delete(Row),
    Same(Row),
}

impl Change {
    fn actions(&self) -> &'static [RowAction] {
        use RowAction::{Archive, Delete, Insert, Restore, Same, Update};
        match self {
            Self::Insert(_) => &[Insert],
            Self::Update(_, _, UpdateKind::Update) => &[Update],
            Self::Update(_, _, UpdateKind::Archive) => &[Archive],
            Self::Update(_, _, UpdateKind::Restore) => &[Restore],
            Self::Update(_, _, UpdateKind::UpdateAndRestore) => &[Update, Restore],
            Self::Delete(_) => &[Delete],
            Self::Same(_) => &[Same],
        }
    }
}

fn key(row: &Row, columns: &[String]) -> Result<String, DbAdminError> {
    let values: Option<Vec<_>> = columns
        .iter()
        .map(|name| row.get(name).filter(|value| !value.is_null()))
        .collect();
    values
        .map(|values| Value::Array(values.into_iter().cloned().collect()).to_string())
        .ok_or(DbAdminError::Message(
            "Dataset keys must be present and non-null",
        ))
}

fn predicate(columns: &Row, left: &str, right: &str) -> String {
    if columns.is_empty() {
        return "true".into();
    }
    columns
        .iter()
        .map(|(name, value)| {
            let column = ident(name);
            if value.is_null() {
                format!("{left}.{column} IS NULL")
            } else {
                format!("{left}.{column} IS NOT DISTINCT FROM {right}.{column}")
            }
        })
        .collect::<Vec<_>>()
        .join(" AND ")
}

fn filter_input(
    format: &RowFormat,
    alias: &str,
    json: &str,
    columns: &Row,
) -> Result<String, DbAdminError> {
    format.record_input(
        alias,
        json,
        columns
            .iter()
            .filter_map(|(name, value)| (!value.is_null()).then_some(name.as_str())),
    )
}

fn equality<'a>(columns: impl Iterator<Item = &'a str>, left: &str, right: &str) -> String {
    let columns = columns
        .map(|name| {
            let column = ident(name);
            format!("{left}.{column} IS NOT DISTINCT FROM {right}.{column}")
        })
        .collect::<Vec<_>>();
    if columns.is_empty() {
        return "true".into();
    }
    columns.join(" AND ")
}

fn equivalent_values(left: &Value, right: &Value, float_tolerance: bool) -> bool {
    left == right
        || (float_tolerance
            && left
                .as_f64()
                .zip(right.as_f64())
                .is_some_and(|(left, right)| {
                    left.is_finite()
                        && right.is_finite()
                        && (left - right).abs() <= BDDADMIN_FLOAT_TOLERANCE
                }))
}

fn fields(row: &Row, prefix: &str) -> String {
    row.keys()
        .map(|key| format!("{prefix}{}", ident(key)))
        .collect::<Vec<_>>()
        .join(", ")
}

async fn normalize(
    connection: &mut PgConnection,
    format: &RowFormat,
    row: &Row,
) -> Result<Row, DbAdminError> {
    if row.is_empty() {
        return Ok(Row::new());
    }
    let input = format.record_input("typed", "$1::text::jsonb", row.keys().map(String::as_str))?;
    let record = format.sparse_expression("typed", row);
    let typed: String = sqlx::query_scalar(sqlx::AssertSqlSafe(format!("SELECT {record} FROM {input}")))
        .bind(Value::Object(row.clone()).to_string())
        .fetch_one(connection)
        .await?;
    serde_json::from_str(&typed)
        .map_err(|_| DbAdminError::Message("Invalid typed dataset row returned by PostgreSQL"))
}

async fn normalize_filter(
    connection: &mut PgConnection,
    format: &RowFormat,
    filter: &Row,
) -> Result<Row, DbAdminError> {
    let mut typed = Row::new();
    let mut nulls = Row::new();
    for (name, value) in filter {
        if value.is_null() {
            if format.column(name).is_none() {
                return Err(DbAdminError::Message("Dataset contains an unknown column"));
            }
            nulls.insert(name.clone(), Value::Null);
        } else {
            typed.insert(name.clone(), value.clone());
        }
    }
    let mut normalized = normalize(connection, format, &typed).await?;
    normalized.extend(nulls);
    Ok(normalized)
}

struct Selection {
    cte: String,
    predicate: String,
    projection: String,
}

#[derive(sqlx::FromRow)]
struct EncodedRow {
    stored: String,
    projected: Option<String>,
}

struct SelectedRow {
    stored: Row,
    projected: Row,
}

async fn rows(
    connection: &mut PgConnection,
    scan: &str,
    format: &RowFormat,
    filter: &Row,
    archived_at: Option<&str>,
    selection: Option<&Selection>,
) -> Result<Vec<SelectedRow>, DbAdminError> {
    let predicate = predicate(filter, "current", "filter");
    let filter_input = filter_input(format, "filter", "$1::text::jsonb", filter)?;
    let active = archived_at
        .map(|field| format!(" AND current.{} IS NULL", ident(field)))
        .unwrap_or_default();
    let record = format.expression("current");
    let (cte, scoped, projection) = selection.map_or(("", "", "NULL::text"), |selection| {
        (
            selection.cte.as_str(),
            selection.predicate.as_str(),
            selection.projection.as_str(),
        )
    });
    let values: Vec<EncodedRow> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "{cte}SELECT {record} AS stored, {projection} AS projected FROM {scan} AS current,
            {filter_input}
         WHERE {predicate}{active}{scoped}"
    )))
    .bind(Value::Object(filter.clone()).to_string())
    .fetch_all(connection)
    .await?;
    values
        .into_iter()
        .map(|row| {
            let stored = serde_json::from_str(&row.stored)
                .map_err(|_| DbAdminError::Message("Invalid dataset row returned by PostgreSQL"))?;
            let projected = row
                .projected
                .map(|value| serde_json::from_str(&value))
                .transpose()
                .map_err(|_| {
                    DbAdminError::Message("Invalid projected dataset row returned by PostgreSQL")
                })?
                .unwrap_or_default();
            Ok(SelectedRow { stored, projected })
        })
        .collect()
}

async fn selection_query(
    connection: &mut PgConnection,
    custom_select: Option<&str>,
    keys: &[String],
    compare_columns: &BTreeSet<String>,
    format: &RowFormat,
) -> Result<Option<Selection>, DbAdminError> {
    let Some(query) = custom_select else {
        return if compare_columns.is_empty() {
            Ok(None)
        } else {
            Err(DbAdminError::Message(
                "compare_columns requires custom_select",
            ))
        };
    };
    if keys.iter().any(|key| compare_columns.contains(key)) {
        return Err(DbAdminError::Message(
            "compare_columns cannot project dataset keys",
        ));
    }
    let query = query.trim().trim_end_matches(';').trim_end();
    if !query.split_whitespace().next().is_some_and(|word| {
        word.eq_ignore_ascii_case("SELECT") || word.eq_ignore_ascii_case("WITH")
    }) {
        return Err(DbAdminError::Message(
            "custom_select requires a SELECT query",
        ));
    }
    // Describe the standalone query before embedding it. PostgreSQL then
    // checks the SELECT again as a subquery, within the caller's transaction.
    let description = connection.prepare(sqlx::AssertSqlSafe(query).into_sql_str()).await?;
    if description
        .parameters()
        .is_some_and(|parameters| match parameters {
            Either::Left(types) => !types.is_empty(),
            Either::Right(count) => count != 0,
        })
    {
        return Err(DbAdminError::Message(
            "custom_select does not accept parameters",
        ));
    }
    for (name, kind) in keys.iter().map(|name| (name, "key")).chain(
        compare_columns
            .iter()
            .map(|name| (name, "comparison column")),
    ) {
        if description
            .columns()
            .iter()
            .filter(|column| column.name() == name)
            .count()
            != 1
        {
            return Err(DbAdminError::Plan(format!(
                "custom_select must return dataset {kind} {name} exactly once"
            )));
        }
    }
    let mut fields = keys.iter().map(|name| ident(name)).collect::<Vec<_>>();
    for name in compare_columns {
        let column = format
            .columns
            .iter()
            .find(|column| &column.name == name && !column.generated)
            .ok_or_else(|| DbAdminError::Plan(format!("Invalid comparison column: {name}")))?;
        let name = ident(name);
        fields.push(format!(
            "CAST(selection.{name} AS {}) AS {name}",
            column.sql_type
        ));
    }
    let fields = fields.join(", ");
    let matches = equality(keys.iter().map(String::as_str), "current", "selected");
    let projection = if compare_columns.is_empty() {
        "NULL::text".into()
    } else {
        let record = format.projection("selected", compare_columns, keys);
        format!("(SELECT DISTINCT {record} FROM selected WHERE {matches})::text")
    };
    Ok(Some(Selection {
        cte: format!(
            "WITH selected AS MATERIALIZED (
                SELECT {fields} FROM (\n{query}\n) AS selection
            ) "
        ),
        predicate: format!(" AND EXISTS (SELECT FROM selected WHERE {matches})"),
        projection,
    }))
}

async fn lock_scope(
    connection: &mut PgConnection,
    table: &str,
    lock: &str,
) -> Result<String, DbAdminError> {
    let local = format!("ONLY {table}");
    sqlx::query(sqlx::AssertSqlSafe(format!("LOCK TABLE {local} IN {lock} MODE")))
        .execute(&mut *connection)
        .await?;
    let partitioned: bool =
        sqlx::query_scalar("SELECT relkind = 'p' FROM pg_class WHERE oid = $1::text::regclass")
            .bind(table)
            .fetch_one(&mut *connection)
            .await?;
    // Partitions store the rows of their parent. A traditional inheritor
    // stores its own rows and may use a separate reference dataset.
    if partitioned {
        sqlx::query(sqlx::AssertSqlSafe(format!("LOCK TABLE {table} IN {lock} MODE")))
            .execute(&mut *connection)
            .await?;
        Ok(table.to_owned())
    } else {
        Ok(local)
    }
}

#[derive(sqlx::FromRow)]
struct MatchedKey {
    position: i64,
    duplicate_count: i64,
    in_scope: bool,
    current: Option<String>,
}

async fn match_keys(
    connection: &mut PgConnection,
    scan: &str,
    format: &RowFormat,
    keys: &[String],
    input: &[Row],
    filter: &Row,
) -> Result<Vec<Option<String>>, DbAdminError> {
    let partition = keys
        .iter()
        .map(|name| format!("source.{}", ident(name)))
        .collect::<Vec<_>>()
        .join(", ");
    let target_keys = keys
        .iter()
        .map(|name| format!("current.{}", ident(name)))
        .collect::<Vec<_>>()
        .join(", ");
    let target_scope = predicate(filter, "current", "filter");
    let input_scope = predicate(filter, "source", "filter");
    // Source keys were validated as non-null. Equality lets PostgreSQL use
    // the key's operator class for joins and comparisons.
    let matching_keys = keys
        .iter()
        .map(|name| {
            let column = ident(name);
            format!("current.{column} = source.{column}")
        })
        .collect::<Vec<_>>()
        .join(" AND ");
    let filter_json = Value::Object(filter.clone()).to_string();
    let existing_filter = filter_input(format, "filter", "$1::text::jsonb", filter)?;
    let duplicate: bool = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        "SELECT EXISTS (SELECT FROM {scan} AS current, {existing_filter}
         WHERE {target_scope} GROUP BY {target_keys} HAVING count(*) > 1)"
    )))
    .bind(&filter_json)
    .fetch_one(&mut *connection)
    .await?;
    if duplicate {
        return Err(DbAdminError::Message("Duplicate target key in dataset"));
    }

    let input_json = serde_json::to_string(input)
        .map_err(|_| DbAdminError::Message("Could not encode dataset keys"))?;
    let source_columns: BTreeSet<_> = keys
        .iter()
        .chain(filter.keys())
        .map(String::as_str)
        .collect();
    let source = format.record_input("source", "payload.data", source_columns)?;
    let match_filter = filter_input(format, "filter", "$2::text::jsonb", filter)?;
    let record = format.expression("current");
    let matched: Vec<MatchedKey> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT payload.position,
             count(*) OVER (PARTITION BY {partition}) AS duplicate_count,
             ({input_scope}) AS in_scope,
             {record} AS current
         FROM jsonb_array_elements($1::text::jsonb) WITH ORDINALITY AS payload(data, position)
         CROSS JOIN LATERAL {source}
         CROSS JOIN {match_filter}
         LEFT JOIN {scan} AS current ON ({target_scope}) AND ({matching_keys})
         ORDER BY payload.position"
    )))
    .bind(input_json)
    .bind(filter_json)
    .fetch_all(connection)
    .await?;
    let mut resolved = Vec::with_capacity(input.len());
    for (index, row) in matched.into_iter().enumerate() {
        if row.duplicate_count != 1 || row.position != (index + 1) as i64 {
            return Err(DbAdminError::Message("Duplicate source key in dataset"));
        }
        if !row.in_scope {
            return Err(DbAdminError::Message("Dataset row is outside its filter"));
        }
        let stored_key = row
            .current
            .map(|json| {
                let current = serde_json::from_str(&json).map_err(|_| {
                    DbAdminError::Message("Invalid dataset key returned by PostgreSQL")
                })?;
                key(&current, keys)
            })
            .transpose()?;
        resolved.push(stored_key);
    }
    Ok(resolved)
}

impl Dataset {
    pub fn scope(&self) -> (&str, &str) {
        (&self.schema, &self.table)
    }

    pub async fn export(
        connection: &mut PgConnection,
        schema: String,
        table: String,
        key_columns: Vec<String>,
        options: ExportOptions,
    ) -> Result<Self, DbAdminError> {
        let mut transaction = connection.begin().await?;
        sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ, READ ONLY")
            .execute(&mut *transaction)
            .await?;
        let dataset =
            Self::export_in_transaction(&mut transaction, schema, table, key_columns, options)
                .await?;
        transaction.commit().await?;
        Ok(dataset)
    }

    async fn export_in_transaction(
        connection: &mut PgConnection,
        schema: String,
        table: String,
        key_columns: Vec<String>,
        mut options: ExportOptions,
    ) -> Result<Self, DbAdminError> {
        if key_columns.is_empty() || schema.starts_with("pg_") || schema == "information_schema" {
            return Err(DbAdminError::Message("Invalid dataset key or schema"));
        }
        let name = format!("{}.{}", ident(&schema), ident(&table));
        search_path(connection, &schema).await?;
        let scan = lock_scope(connection, &name, "ACCESS SHARE").await?;
        let format = RowFormat::inspect(connection, &name).await?;
        let value_format = ValueFormat::use_portable_settings(connection).await?;
        let generated: BTreeSet<_> = format
            .columns
            .iter()
            .filter(|column| column.generated)
            .map(|column| &column.name)
            .collect();
        let known: BTreeSet<_> = format
            .columns
            .iter()
            .map(|column| column.name.clone())
            .collect();
        if options.bddadmin_projection {
            export_projection::configure(&mut options, &known);
        }
        if key_columns.iter().collect::<BTreeSet<_>>().len() != key_columns.len()
            || key_columns.iter().any(|column| {
                !known.contains(column)
                    || generated.contains(column)
                    || options.omit_columns.contains(column)
            })
            || options
                .omit_columns
                .iter()
                .any(|column| !known.contains(column))
            || options
                .archived_at
                .as_ref()
                .is_some_and(|column| !known.contains(column))
            || options.filter.keys().any(|column| {
                options.omit_columns.contains(column)
                    || options.transformers.contains_key(column)
                    || generated.contains(column)
            })
            || options.compare_columns.iter().any(|name| {
                options.filter.contains_key(name)
                    || options.omit_columns.contains(name)
                    || options.archived_at.as_ref() == Some(name)
            })
        {
            return Err(DbAdminError::Message(
                "Dataset export has invalid keys, filter, or excluded columns",
            ));
        }
        if options.bddadmin_projection {
            export_projection::validate_transformers(&key_columns, &options)?;
        }
        let filter = normalize_filter(connection, &format, &options.filter).await?;
        let selection = selection_query(
            connection,
            options.custom_select.as_deref(),
            &key_columns,
            &options.compare_columns,
            &format,
        )
        .await?;
        let mut transformations = Transformations::new(&options.transformers, &known)?;
        let mut exported = Vec::new();
        let projection = options.bddadmin_projection.then_some(&format);
        for selected in rows(
            connection,
            &scan,
            &format,
            &filter,
            options.archived_at.as_deref(),
            selection.as_ref(),
        )
        .await?
        {
            let mut row = selected.stored;
            row.extend(selected.projected);
            row.retain(|column, _| {
                !generated.contains(column) && !options.omit_columns.contains(column)
            });
            if transformations
                .apply_to_row(connection, &mut row, projection)
                .await?
            {
                exported.push(row);
            }
        }
        if let Some(query) = options.row_transform.as_deref() {
            exported = transform_rows(connection, &exported, query)
                .await
                .map_err(|error| {
                    DbAdminError::Plan(format!("Dataset row transform for {name} failed: {error}"))
                })?;
            for row in &exported {
                if row.keys().any(|column| {
                    !known.contains(column)
                        || generated.contains(column)
                        || options.omit_columns.contains(column)
                }) {
                    return Err(DbAdminError::Message(
                        "Dataset row transform supplied an unavailable column",
                    ));
                }
                if filter.keys().any(|name| !row.contains_key(name)) {
                    return Err(DbAdminError::Message(
                        "Dataset row transform omitted a filter column",
                    ));
                }
                key(row, &key_columns)?;
            }
            match_keys(connection, &scan, &format, &key_columns, &exported, &filter).await?;
        }
        if options.bddadmin_projection {
            export_projection::clean_rows(&format, &key_columns, &options, &mut exported);
        }
        let mut by_key = BTreeMap::new();
        for row in exported {
            if by_key.insert(key(&row, &key_columns)?, row).is_some() {
                return Err(DbAdminError::Message("Duplicate source key in dataset"));
            }
        }
        value_format.restore(connection).await?;
        Ok(Self {
            schema,
            table,
            key: key_columns,
            rows: by_key.into_values().collect(),
            id_column: options.id_column,
            legacy_sequence: None,
            import: None,
            filter,
            custom_select: options.custom_select,
            compare_columns: options.compare_columns,
            bddadmin_float_tolerance: false,
            insert: true,
            update: true,
            return_insert_data: false,
            events: None,
            removal: Removal::Preserve,
            update_columns: BTreeSet::new(),
            ignore_columns: BTreeSet::new(),
            update_only_null: BTreeSet::new(),
            history: None,
            transformers: BTreeMap::new(),
        })
    }

    pub async fn merge(
        &self,
        connection: &mut PgConnection,
        apply: bool,
        writes: super::Writes,
    ) -> Result<Summary, DbAdminError> {
        let mut transaction = connection.begin().await?;
        if !apply {
            sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ, READ ONLY")
                .execute(&mut *transaction)
                .await?;
        }
        let summary = self.merge_in_transaction(&mut transaction, apply, writes).await?;
        transaction.commit().await?;
        Ok(summary)
    }

    async fn merge_in_transaction(
        &self,
        transaction: &mut PgConnection,
        apply: bool,
        writes: super::Writes,
    ) -> Result<Summary, DbAdminError> {
        if self.key.is_empty()
            || self.key.iter().collect::<BTreeSet<_>>().len() != self.key.len()
            || (matches!(self.removal, Removal::Archive) && self.history.is_none())
            || self.schema.starts_with("pg_")
            || self.schema == "information_schema"
        {
            return Err(DbAdminError::Message(
                "Invalid dataset key, schema, or history settings",
            ));
        }
        let table = format!("{}.{}", ident(&self.schema), ident(&self.table));
        // Keep local names available to transformers. Restore the caller's
        // search path before releasing a savepoint in a wider DDL transaction.
        let original_path: String = sqlx::query_scalar("SHOW search_path")
            .fetch_one(&mut *transaction)
            .await?;
        search_path(transaction, &self.schema).await?;
        if apply {
            sqlx::query("SELECT pg_advisory_xact_lock($1)")
                .bind(LOCK_KEY)
                .execute(&mut *transaction)
                .await?;
        }
        let lock = if apply {
            "SHARE ROW EXCLUSIVE"
        } else {
            "ACCESS SHARE"
        };
        let scan = lock_scope(transaction, &table, lock).await?;
        let format = RowFormat::inspect(transaction, &table).await?;
        let value_format = ValueFormat::use_portable_settings(transaction).await?;
        let filter = normalize_filter(transaction, &format, &self.filter).await?;
        let history_timestamp: String = sqlx::query_scalar(
            "SELECT COALESCE($1::text::timestamptz, transaction_timestamp())::text",
        )
        .bind(
            self.history
                .as_ref()
                .and_then(|history| history.timestamp.as_deref()),
        )
        .fetch_one(&mut *transaction)
        .await?;
        let history_timestamp = Value::String(history_timestamp);
        let sequence_column = self
            .legacy_sequence
            .as_ref()
            .and_then(|sequence| sequence.column.as_deref());
        let id_column = self
            .id_column
            .as_deref()
            .or(sequence_column)
            .unwrap_or("id");
        let legacy_identifier = if self.insert && self.legacy_sequence.is_some() {
            if sequence_column.is_some_and(|column| column != id_column) {
                return Err(DbAdminError::Message(
                    "Dataset legacy sequence column must match id_column",
                ));
            }
            let column = format.column(id_column).ok_or_else(|| {
                DbAdminError::Plan(format!("Unknown PostgreSQL column {id_column}"))
            })?;
            (!column.has_default).then_some(id_column)
        } else {
            None
        };
        let import = self.import.as_ref().filter(|import| {
            self.insert
                && import.id != 0
                && format.column(&import.column).is_some()
                && format.column(&import.code_column).is_some()
        });
        let history_fields: BTreeSet<_> = self
            .history
            .iter()
            .flat_map(History::columns)
            .cloned()
            .collect();
        if self
            .compare_columns
            .iter()
            .any(|name| filter.contains_key(name) || history_fields.contains(name))
        {
            return Err(DbAdminError::Message(
                "compare_columns cannot project filter or history columns",
            ));
        }
        let selection = selection_query(
            transaction,
            self.custom_select.as_deref(),
            &self.key,
            &self.compare_columns,
            &format,
        )
        .await?;
        if let Some(history) = &self.history {
            if history_fields.len() != history.columns().count()
                || history_fields
                    .iter()
                    .any(|name| filter.contains_key(name) || self.key.contains(name))
            {
                return Err(DbAdminError::Message(
                    "History columns overlap each other, the key, or the filter",
                ));
            }
            if history_fields
                .iter()
                .any(|name| format.column(name).is_none_or(|column| column.generated))
            {
                return Err(DbAdminError::Message(
                    "Dataset history requires existing writable columns",
                ));
            }
        }
        let known: BTreeSet<_> = format
            .columns
            .iter()
            .map(|column| column.name.clone())
            .collect();
        let floating_columns = self.bddadmin_float_tolerance.then(|| {
            format
                .columns
                .iter()
                .filter(|column| column.floating)
                .map(|column| column.name.as_str())
                .collect::<BTreeSet<_>>()
        });
        let mut transformations = Transformations::new(&self.transformers, &known)?;
        let mut input = Vec::with_capacity(self.rows.len());
        for row in &self.rows {
            let mut row = row.clone();
            transformations.apply(transaction, &mut row).await?;
            // These nulls may receive values on insertion. Preserve them for
            // matching without validating them against domains prematurely.
            let null_source = import
                .map(|import| import.column.as_str())
                .filter(|column| row.get(*column).is_some_and(Value::is_null));
            let null_identifier =
                legacy_identifier.filter(|column| row.get(*column).is_some_and(Value::is_null));
            for column in null_source.into_iter().chain(null_identifier) {
                row.remove(column);
            }
            let mut row = normalize(transaction, &format, &row).await?;
            for column in null_source.into_iter().chain(null_identifier) {
                row.insert(column.to_owned(), Value::Null);
            }
            if filter.keys().any(|name| !row.contains_key(name)) {
                return Err(DbAdminError::Message(
                    "Dataset row is missing a filter column",
                ));
            }
            key(&row, &self.key)?;
            input.push(row);
        }

        let resolved = match_keys(transaction, &scan, &format, &self.key, &input, &filter).await?;
        let mut new_rows = BTreeMap::new();
        let mut fresh_rows = Vec::new();
        for (row, key) in input.into_iter().zip(resolved) {
            if let Some(key) = key {
                new_rows.insert(key, row);
            } else {
                fresh_rows.push(row);
            }
        }

        let selected_rows = rows(
            transaction,
            &scan,
            &format,
            &filter,
            None,
            selection.as_ref(),
        )
        .await?;
        let mut changes = Vec::new();
        let mut summary = Summary::default();
        let event_options = self
            .events
            .as_ref()
            .filter(|options| apply && (options.report || options.channel.is_some()));
        if event_options.and_then(|options| options.channel.as_deref()) == Some("") {
            return Err(DbAdminError::Message(
                "Dataset notification channel cannot be empty",
            ));
        }
        let include_unchanged = event_options.is_some_and(|options| options.include_unchanged);
        for selected in selected_rows {
            let old = selected.stored;
            let row_key = key(&old, &self.key)?;
            let locator: Row = self
                .key
                .iter()
                .map(|name| (name.clone(), old[name].clone()))
                .chain(filter.clone())
                .collect();
            let archived = self
                .history
                .as_ref()
                .is_some_and(|history| !old[&history.archived_at].is_null());
            let change = if let Some(mut new) = new_rows.remove(&row_key) {
                let restore = self.history.as_ref().filter(|history| {
                    archived
                        && history.restore
                        && new.get(&history.archived_at).is_none_or(Value::is_null)
                });
                new.retain(|name, value| {
                    self.update
                        // BddAdmin keeps the recorded identity of a matched row.
                        && name != id_column
                        && !self.key.contains(name)
                        && !history_fields.contains(name)
                        && (self.update_columns.is_empty() || self.update_columns.contains(name))
                        && !self.ignore_columns.contains(name)
                        && (!self.update_only_null.contains(name) || old[name].is_null())
                        && !equivalent_values(
                            selected.projected.get(name).unwrap_or(&old[name]),
                            value,
                            floating_columns.as_ref().is_some_and(|columns| columns.contains(name.as_str())),
                        )
                });
                let updated = !new.is_empty();
                if updated {
                    summary.update += 1;
                    if let Some(history) = &self.history {
                        history.audit_update(&mut new, &history_timestamp);
                    }
                }
                if let Some(history) = restore {
                    summary.restore += 1;
                    history.archive(&mut new, &Value::Null, &Value::Null);
                }
                let kind = match (updated, restore.is_some()) {
                    (true, true) => Some(UpdateKind::UpdateAndRestore),
                    (true, false) => Some(UpdateKind::Update),
                    (false, true) => Some(UpdateKind::Restore),
                    (false, false) => None,
                };
                kind.map(|kind| Change::Update(locator, new, kind))
            } else {
                match self.removal {
                    Removal::Delete => {
                        summary.delete += 1;
                        Some(Change::Delete(locator))
                    }
                    Removal::Archive if !archived => {
                        let history = self.history.as_ref().unwrap();
                        let mut patch = Row::new();
                        history.archive(
                            &mut patch,
                            &history_timestamp,
                            history.actor.as_ref().unwrap_or(&Value::Null),
                        );
                        summary.archive += 1;
                        Some(Change::Update(locator, patch, UpdateKind::Archive))
                    }
                    _ => None,
                }
            };
            if let Some(change) = change {
                changes.push(change);
            } else if include_unchanged {
                changes.push(Change::Same(old));
            }
        }
        if !new_rows.is_empty() {
            return Err(DbAdminError::Message(
                "Dataset row matches a target outside custom_select",
            ));
        }
        if self.insert {
            for mut row in fresh_rows {
                if let Some(column) = legacy_identifier
                    && row.get(column).is_none_or(Value::is_null)
                    && (filter.contains_key(column) || history_fields.contains(column))
                {
                    return Err(DbAdminError::Message(
                        "Dataset legacy identifier overlaps the filter or history",
                    ));
                }
                if let Some(import) = import
                    && row.get(&import.column).is_none_or(Value::is_null)
                {
                    if import.column == id_column
                        || filter.contains_key(&import.column)
                        || history_fields.contains(&import.column)
                    {
                        return Err(DbAdminError::Message(
                            "Dataset import column overlaps the identity, filter, or history",
                        ));
                    }
                    row.insert(import.column.clone(), Value::from(import.id));
                }
                if let Some(history) = &self.history {
                    history.audit_insert(&mut row, &history_timestamp);
                }
                summary.insert += 1;
                changes.push(Change::Insert(row));
            }
        }
        if apply {
            let returned = if self.return_insert_data {
                summary.insert_data = Some(Vec::new());
                if summary.insert != 0 {
                    Some(returned_keys(transaction, &table, &self.key).await?)
                } else {
                    None
                }
            } else {
                None
            };
            if event_options.is_some_and(|options| options.report) {
                summary.events = Some(Vec::new());
            }
            let merge_id = event_options.map(|_| Uuid::new_v4().to_string());
            let total = changes.len();
            for (index, mut change) in changes.into_iter().enumerate() {
                let actions = change.actions();
                let return_insert = matches!(change, Change::Insert(_)) && returned.is_some();
                if let Some(column) = legacy_identifier
                    && let Change::Insert(row) = &mut change
                    && row.get(column).is_none_or(Value::is_null)
                {
                    let id = next_legacy_sequence_value(
                        transaction,
                        &self.schema,
                        &self.table,
                        column,
                    )
                    .await?
                    .ok_or(DbAdminError::Message(
                        "No dedicated legacy sequence for the configured PostgreSQL identifier",
                    ))?;
                    row.insert(column.to_owned(), Value::from(id));
                }
                let result = apply_change(
                    transaction,
                    &table,
                    &scan,
                    &format,
                    return_insert || event_options.is_some(),
                    change,
                )
                .await?;
                let Some(row) = result else { continue };
                if return_insert
                    && let (Some(names), Some(data)) = (&returned, &mut summary.insert_data)
                {
                    data.push(project_fields(&row, names.iter()));
                }
                if let (Some(options), Some(merge_id)) = (event_options, merge_id.as_ref()) {
                    let event = MergeEvent {
                        schema: self.schema.clone(),
                        table: self.table.clone(),
                        merge_id: merge_id.clone(),
                        position: index + 1,
                        total,
                        actions,
                        key: project_fields(&row, self.key.iter()),
                        data: options.include_data.then_some(row),
                    };
                    if let Some(channel) = &options.channel {
                        let payload = serde_json::to_string(&event).map_err(|_| {
                            DbAdminError::Message("Could not encode dataset merge event")
                        })?;
                        sqlx::query("SELECT pg_catalog.pg_notify($1, $2)")
                            .bind(channel)
                            .bind(payload)
                            .execute(&mut *transaction)
                            .await?;
                    }
                    if let Some(events) = &mut summary.events {
                        events.push(event);
                    }
                }
            }
        }
        value_format.restore(transaction).await?;
        sqlx::query("SELECT set_config('search_path', $1, true)")
            .bind(original_path)
            .execute(&mut *transaction)
            .await?;
        if apply && self.schema == "public"
            && [summary.insert, summary.update, summary.delete, summary.archive, summary.restore]
                .into_iter().any(|count| count > 0)
        {
            // PostgreSQL folds identical notifications within an outer merge.
            writes.stage(transaction).await?;
        }
        Ok(summary)
    }
}

fn project_fields<'a>(row: &Row, names: impl Iterator<Item = &'a String>) -> Row {
    names
        .filter_map(|name| row.get(name).map(|value| (name.clone(), value.clone())))
        .collect()
}

async fn returned_keys(
    connection: &mut PgConnection,
    table: &str,
    keys: &[String],
) -> Result<BTreeSet<String>, DbAdminError> {
    let primary: Vec<String> = sqlx::query_scalar(
        "SELECT a.attname::text FROM pg_index i
         CROSS JOIN LATERAL unnest(i.indkey) WITH ORDINALITY AS key(number, position)
         JOIN pg_attribute a ON a.attrelid = i.indrelid AND a.attnum = key.number
         WHERE i.indrelid = $1::text::regclass AND i.indisprimary
            AND key.position <= i.indnkeyatts",
    )
    .bind(table)
    .fetch_all(connection)
    .await?;
    Ok(primary.into_iter().chain(keys.iter().cloned()).collect())
}

async fn apply_change(
    connection: &mut PgConnection,
    table: &str,
    scan: &str,
    format: &RowFormat,
    return_row: bool,
    change: Change,
) -> Result<Option<Row>, DbAdminError> {
    const WRONG_ROW_COUNT: &str = "Dataset write did not affect exactly one row";
    let (mut sql, bindings) = match change {
        Change::Insert(row) => {
            let columns = fields(&row, "");
            let values = fields(&row, "incoming.");
            let incoming = format.record_input(
                "incoming",
                "$1::text::jsonb",
                row.keys().map(String::as_str),
            )?;
            (
                format!(
                    "INSERT INTO {table} AS current ({columns}) OVERRIDING SYSTEM VALUE
                     SELECT {values} FROM {incoming}"
                ),
                vec![row],
            )
        }
        Change::Update(locator, patch, _) => {
            let condition = predicate(&locator, "current", "locator");
            let columns = fields(&patch, "");
            let values = fields(&patch, "incoming.");
            let located = filter_input(format, "locator", "$1::text::jsonb", &locator)?;
            let incoming = format.record_input(
                "incoming",
                "$2::text::jsonb",
                patch.keys().map(String::as_str),
            )?;
            (
                format!(
                    "UPDATE {scan} AS current SET ({columns}) = (SELECT {values})
                     FROM {located}, {incoming}
                     WHERE {condition}"
                ),
                vec![locator, patch],
            )
        }
        Change::Delete(locator) => {
            let condition = predicate(&locator, "current", "locator");
            let located = filter_input(format, "locator", "$1::text::jsonb", &locator)?;
            (
                format!(
                    "DELETE FROM {scan} AS current
                     USING {located}
                     WHERE {condition}"
                ),
                vec![locator],
            )
        }
        Change::Same(row) => return Ok(Some(row)),
    };
    if return_row {
        sql.push_str(" RETURNING ");
        sql.push_str(&format.expression("current"));
    }
    let mut query = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()));
    for row in bindings {
        query = query.bind(Value::Object(row).to_string());
    }
    if return_row {
        let mut results = query.fetch(connection);
        let result = poll_fn(|context| results.as_mut().poll_next(context))
            .await
            .transpose()?
            .ok_or(DbAdminError::Message(WRONG_ROW_COUNT))?;
        if poll_fn(|context| results.as_mut().poll_next(context))
            .await
            .transpose()?
            .is_some()
        {
            return Err(DbAdminError::Message(WRONG_ROW_COUNT));
        }
        let data: &str = result.try_get(0)?;
        return serde_json::from_str(data)
            .map(Some)
            .map_err(|_| DbAdminError::Message("Invalid dataset row returned by PostgreSQL"));
    }
    if query.execute(connection).await?.rows_affected() != 1 {
        return Err(DbAdminError::Message(WRONG_ROW_COUNT));
    }
    Ok(None)
}
