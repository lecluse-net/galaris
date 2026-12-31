pub mod directory;

use std::{
    collections::{BTreeMap, BTreeSet},
    fs, io,
    path::{Path, PathBuf},
};

use serde::{Deserialize, Deserializer, Serialize, de, de::DeserializeOwned};
use serde_json::Value;
use sqlx::{Connection, Either, Executor, SqlSafeStr, Statement, PgConnection};

use super::{Dataset, ExportOptions, Row, Summary, returned_keys};
use super::super::{
    DbAdminError, LOCK_KEY,
    ddl::{ident, qualified, search_path, valid_schema},
};

type Tables<T> = BTreeMap<String, BTreeMap<String, T>>;
type JsonTables = Tables<Option<Vec<Row>>>;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Manifest {
    #[serde(default = "standard_actions")]
    actions: BTreeSet<String>,
    sources: Vec<Source>,
    tables: Vec<Job>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExportManifest {
    tables: Vec<ExportTable>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ExportTable {
    schema: String,
    table: String,
    #[serde(default)]
    key: Vec<String>,
    #[serde(default)]
    options: ExportOptions,
}

impl ExportManifest {
    pub async fn make(self, connection: &mut PgConnection) -> Result<JsonTables, DbAdminError> {
        let mut scopes = BTreeSet::new();
        for table in &self.tables {
            if !valid_schema(&table.schema)
                || table.table.is_empty()
                || !scopes.insert((&table.schema, &table.table))
            {
                return Err(DbAdminError::Message(
                    "Dataset export has an invalid or duplicate table",
                ));
            }
        }
        let mut transaction = connection.begin().await?;
        sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ, READ ONLY")
            .execute(&mut *transaction)
            .await?;
        let mut source = JsonTables::new();
        for table in self.tables {
            let ExportTable {
                schema,
                table,
                mut key,
                options,
            } = table;
            if key.is_empty() {
                key = returned_keys(&mut transaction, &qualified(&schema, &table), &[])
                    .await?
                    .into_iter()
                    .collect();
            }
            let dataset =
                Dataset::export_in_transaction(&mut transaction, schema, table, key, options)
                    .await?;
            source
                .entry(dataset.schema)
                .or_default()
                .insert(dataset.table, Some(dataset.rows));
        }
        transaction.commit().await?;
        Ok(source)
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Job {
    #[serde(default = "standard_actions")]
    actions: BTreeSet<String>,
    #[serde(deserialize_with = "dataset_settings")]
    dataset: Dataset,
}

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
enum Source {
    Inline { tables: JsonTables },
    File { path: PathBuf },
    Directory { path: PathBuf },
    Query { tables: Tables<String> },
}

#[derive(Debug, Serialize)]
pub struct TableReport {
    schema: String,
    table: String,
    source: usize,
    summary: Summary,
}

pub struct Selection<'a> {
    sources: &'a [Source],
    jobs: Vec<&'a Job>,
    base: &'a Path,
    action: &'a str,
}

fn standard_actions() -> BTreeSet<String> {
    ["install".into(), "update".into()].into()
}

fn dataset_settings<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Dataset, D::Error> {
    let mut definition = Row::deserialize(deserializer)?;
    if definition.contains_key("rows") {
        return Err(de::Error::custom(
            "Manifest dataset rows must come from a source",
        ));
    }
    definition.insert("rows".into(), Value::Array(Vec::new()));
    definition
        .entry("key")
        .or_insert_with(|| Value::Array(Vec::new()));
    serde_json::from_value(Value::Object(definition)).map_err(de::Error::custom)
}

impl Manifest {
    pub async fn run(
        &self,
        connection: &mut PgConnection,
        base: &Path,
        action: &str,
        target: Option<(&str, &str)>,
        apply: bool,
        writes: super::super::Writes,
    ) -> Result<Vec<TableReport>, DbAdminError> {
        let selection = self.select(base, action, target)?;
        let mut transaction = connection.begin().await?;
        if apply {
            sqlx::query("SELECT pg_advisory_xact_lock($1)")
                .bind(LOCK_KEY)
                .execute(&mut *transaction)
                .await?;
        } else {
            sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ, READ ONLY")
                .execute(&mut *transaction)
                .await?;
        }
        let reports = selection.merge(&mut transaction, apply, writes).await?;
        transaction.commit().await?;
        Ok(reports)
    }

    pub fn select<'a>(
        &'a self,
        base: &'a Path,
        action: &'a str,
        target: Option<(&str, &str)>,
    ) -> Result<Selection<'a>, DbAdminError> {
        if action.is_empty() || !self.actions.contains(action) {
            return Err(DbAdminError::Plan(format!(
                "Unknown dataset action: {action}"
            )));
        }
        let scopes = self
            .tables
            .iter()
            .map(|job| job.dataset.scope())
            .collect::<BTreeSet<_>>();
        if scopes.len() != self.tables.len() {
            return Err(DbAdminError::Message(
                "Dataset manifest contains duplicate tables",
            ));
        }
        if target.is_some_and(|target| !scopes.contains(&target)) {
            return Err(DbAdminError::Message(
                "Dataset manifest does not configure the requested table",
            ));
        }
        if self
            .tables
            .iter()
            .any(|job| !job.actions.is_subset(&self.actions))
        {
            return Err(DbAdminError::Message(
                "Dataset table refers to an undeclared action",
            ));
        }
        let jobs: Vec<_> = self
            .tables
            .iter()
            .filter(|job| {
                job.actions.contains(action)
                    && target.is_none_or(|target| target == job.dataset.scope())
            })
            .collect();
        for job in &jobs {
            let (schema, table) = job.dataset.scope();
            if !valid_schema(schema) || table.is_empty() {
                return Err(DbAdminError::Message("Invalid dataset manifest table"));
            }
        }
        Ok(Selection {
            sources: &self.sources,
            jobs,
            base,
            action,
        })
    }
}

impl Selection<'_> {
    pub fn scopes(&self) -> impl Iterator<Item = (&str, &str)> {
        self.jobs.iter().map(|job| job.dataset.scope())
    }

    pub async fn merge(
        &self,
        connection: &mut PgConnection,
        apply: bool,
        writes: super::super::Writes,
    ) -> Result<Vec<TableReport>, DbAdminError> {
        let mut reports = Vec::new();
        let mut files = BTreeMap::new();
        for job in &self.jobs {
            let (schema, table) = job.dataset.scope();
            let mut selected = None;
            for (index, source) in self.sources.iter().enumerate() {
                let result = source
                    .rows(connection, self.base, &mut files, self.action, schema, table)
                    .await
                    .map_err(|error| {
                        DbAdminError::Plan(format!(
                            "Dataset source {} for {schema}.{table}: {error}",
                            index + 1
                        ))
                    })?;
                if let Some(rows) = result {
                    selected = Some((index + 1, rows));
                    break;
                }
            }
            let Some((source, rows)) = selected else {
                return Err(DbAdminError::Plan(format!(
                    "No dataset source provides {schema}.{table}"
                )));
            };
            let mut dataset = job.dataset.clone();
            dataset.rows = rows;
            if dataset.key.is_empty() {
                dataset.key = returned_keys(
                    connection,
                    &format!("{}.{}", ident(schema), ident(table)),
                    &[],
                )
                .await?
                .into_iter()
                .collect();
                if dataset.key.is_empty() {
                    return Err(DbAdminError::Plan(format!(
                        "Dataset table {schema}.{table} has no primary key; specify key in the manifest"
                    )));
                }
            }
            let summary = dataset
                .merge_in_transaction(connection, apply, writes)
                .await
                .map_err(|error| {
                    DbAdminError::Plan(format!("Dataset merge for {schema}.{table}: {error}"))
                })?;
            reports.push(TableReport {
                schema: schema.to_owned(),
                table: table.to_owned(),
                source,
                summary,
            });
        }
        Ok(reports)
    }
}

impl Source {
    async fn rows(
        &self,
        connection: &mut PgConnection,
        base: &Path,
        files: &mut BTreeMap<PathBuf, Option<JsonTables>>,
        action: &str,
        schema: &str,
        table: &str,
    ) -> Result<Option<Vec<Row>>, DbAdminError> {
        match self {
            Self::Inline { tables } => Ok(find(tables, schema, table).cloned().flatten()),
            Self::File { path } => {
                let data = match files.entry(base.join(path)) {
                    std::collections::btree_map::Entry::Occupied(entry) => entry.into_mut(),
                    std::collections::btree_map::Entry::Vacant(entry) => {
                        let data = read_optional(entry.key())?;
                        entry.insert(data)
                    }
                };
                Ok(data
                    .as_ref()
                    .and_then(|tables| find(tables, schema, table))
                    .cloned()
                    .flatten())
            }
            Self::Directory { path } => {
                let path = directory::table_path(&base.join(path), schema, table)?;
                read_optional::<Option<Vec<Row>>>(&path).map(Option::flatten)
            }
            Self::Query { tables } => {
                let Some(query) = find(tables, schema, table) else {
                    return Ok(None);
                };
                query_rows(connection, schema, query, action).await
            }
        }
    }
}

fn find<'a, T>(tables: &'a Tables<T>, schema: &str, table: &str) -> Option<&'a T> {
    tables.get(schema)?.get(table)
}

fn read_optional<T: DeserializeOwned>(path: &Path) -> Result<Option<T>, DbAdminError> {
    let bytes = match fs::read(path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => {
            return Err(DbAdminError::Plan(format!(
                "Cannot read dataset JSON source ({:?})",
                error.kind()
            )));
        }
    };
    serde_json::from_slice(&bytes).map(Some).map_err(|error| {
        DbAdminError::Plan(format!(
            "Invalid dataset JSON source at line {}, column {}",
            error.line(),
            error.column()
        ))
    })
}

async fn query_rows(
    connection: &mut PgConnection,
    schema: &str,
    query: &str,
    action: &str,
) -> Result<Option<Vec<Row>>, DbAdminError> {
    let query = query.trim().trim_end_matches(';').trim_end();
    if !query.split_whitespace().next().is_some_and(|word| {
        word.eq_ignore_ascii_case("SELECT") || word.eq_ignore_ascii_case("WITH")
    }) {
        return Err(DbAdminError::Message(
            "Dataset query source requires a SELECT",
        ));
    }
    let original_path: String = sqlx::query_scalar("SHOW search_path")
        .fetch_one(&mut *connection)
        .await?;
    search_path(connection, schema).await?;
    let description = connection.prepare(sqlx::AssertSqlSafe(query).into_sql_str()).await?;
    if description.columns().len() != 1 {
        return Err(DbAdminError::Message(
            "Dataset query source must return one JSON column",
        ));
    }
    let params = description.parameters().map_or(0, |params| match params {
        Either::Left(types) => types.len(),
        Either::Right(count) => count,
    });
    let statement = format!("SELECT (\n{query}\n)::text");
    let mut statement = sqlx::query_scalar::<_, Option<String>>(sqlx::AssertSqlSafe(statement.as_str()));
    match params {
        0 => {}
        1 => statement = statement.bind(action),
        _ => {
            return Err(DbAdminError::Message(
                "Dataset query source accepts only the action parameter",
            ));
        }
    }
    let data = statement.fetch_one(&mut *connection).await?;
    sqlx::query("SELECT set_config('search_path', $1, true)")
        .bind(original_path)
        .execute(connection)
        .await?;
    data.map(|data| {
        serde_json::from_str::<Option<Vec<Row>>>(&data).map_err(|_| {
            DbAdminError::Message("Dataset query source must return a JSON array of rows or null")
        })
    })
    .transpose()
    .map(Option::flatten)
}
