//! Transactional reconciliation of public, natural-key datasets.

use std::collections::{BTreeMap, BTreeSet};

use galaris_database::{Connection, Postgres, Row, Settings, Transaction, query, query_scalar};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::{APPLICATION_NAME, postgres};

const AUDIT: &[&str] = &["created_at", "created_by", "updated_at", "updated_by", "deleted_at", "deleted_by"];

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Request {
    database: Settings,
    dataset: Dataset,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Dataset {
    pub table: String,
    pub natural_key: Vec<String>,
    pub rows: Vec<Map<String, Value>>,
    pub update_columns: Option<Vec<String>>,
    pub update_only_null: bool,
    pub delete_missing: bool,
}

#[derive(Default, Serialize)]
pub struct Counts {
    inserted: u64,
    updated: i64,
    restored: i64,
    removed: u64,
}

impl Counts {
    /// Record the rows written by a domain dataset with its own named SQL.
    pub fn from_writes(inserted: u64, updated: i64) -> Self {
        Self { inserted, updated, ..Self::default() }
    }
}

struct Table {
    name: String,
    columns: BTreeMap<String, String>,
    key: Vec<String>,
}

impl Table {
    fn matches(&self, left: &str, right: &str) -> String {
        self.key.iter().map(|name| format!("{left}.{name} IS NOT DISTINCT FROM {right}.{name}"))
            .collect::<Vec<_>>().join(" AND ")
    }

    fn grouped_keys(&self, alias: &str) -> String {
        self.key.iter().map(|name| format!("{alias}.{name}")).collect::<Vec<_>>().join(", ")
    }

    fn wanted(&self) -> String {
        format!("SELECT * FROM pg_catalog.jsonb_populate_recordset(NULL::{}, $1::text::jsonb)", self.name)
    }
}

impl Request {
    pub(crate) async fn run(self) -> Result<Counts, String> {
        let dataset = self.dataset;
        reconcile(&self.database, async |_| Ok(dataset)).await
    }
}

/// Resolve an owned data source and apply its natural-key merge in one transaction.
pub async fn reconcile(
    database: &Settings,
    source: impl AsyncFnOnce(&mut Transaction<'_, Postgres>) -> Result<Dataset, String>,
) -> Result<Counts, String> {
    reconcile_with(database, source, async |_| Ok(())).await
}

/// Keep an owned post-merge initialization and its receipt in the same transaction.
pub async fn reconcile_with(
    database: &Settings,
    source: impl AsyncFnOnce(&mut Transaction<'_, Postgres>) -> Result<Dataset, String>,
    initialize: impl AsyncFnOnce(&mut Transaction<'_, Postgres>) -> Result<(), String>,
) -> Result<Counts, String> {
    transactional(database, async |transaction| {
        let dataset = source(transaction).await?;
        dataset.validate_shape()?;
        let counts = dataset.apply(database, transaction).await?;
        initialize(transaction).await?;
        Ok(counts)
    }).await
}

/// Execute a named domain dataset under DbAdmin's commit/rollback contract.
pub async fn transactional(
    database: &Settings,
    apply: impl AsyncFnOnce(&mut Transaction<'_, Postgres>) -> Result<Counts, String>,
) -> Result<Counts, String> {
    let mut connection = database.connect_for_write(APPLICATION_NAME).await
        .map_err(|error| format!("open DbAdmin dataset connection: {error}"))?;
    let mut transaction = connection.begin().await
        .map_err(|error| format!("begin DbAdmin dataset: {}", database.diagnostic(&error)))?;
    let result = apply(&mut transaction).await;
    match result {
        Ok(counts) => {
            transaction.commit().await
                .map_err(|error| format!("commit DbAdmin dataset: {}", database.diagnostic(&error)))?;
            Ok(counts)
        }
        Err(cause) => match transaction.rollback().await {
            Ok(()) => Err(cause),
            Err(error) => Err(format!("{cause}\nrollback DbAdmin dataset: {}", database.diagnostic(&error))),
        },
    }
}

impl Dataset {
    fn validate_shape(&self) -> Result<(), String> {
        if self.table.len() > 63 {
            return Err("invalid DbAdmin dataset table name".into());
        }
        if self.natural_key.is_empty()
            || self.natural_key.iter().collect::<BTreeSet<_>>().len() != self.natural_key.len()
        {
            return Err("a DbAdmin dataset requires distinct natural-key columns".into());
        }
        if let Some(columns) = &self.update_columns
            && columns.iter().collect::<BTreeSet<_>>().len() != columns.len()
        {
            return Err("a DbAdmin dataset requires distinct update columns".into());
        }
        for row in &self.rows {
            for name in row.keys() {
                if AUDIT.contains(&name.as_str()) {
                    return Err(format!("DbAdmin owns dataset audit column {name:?}"));
                }
            }
            for column in &self.natural_key {
                match row.get(column) {
                    None => return Err(format!("dataset row misses natural-key column {column:?}")),
                    Some(Value::Array(_) | Value::Object(_)) => {
                        return Err(format!("dataset natural-key column {column:?} must be a scalar"));
                    }
                    Some(_) => (),
                }
            }
        }
        Ok(())
    }

    async fn apply(&self, database: &Settings, tx: &mut Transaction<'_, Postgres>) -> Result<Counts, String> {
        let error = |stage, error| format!("{stage}: {}", database.diagnostic(&error));
        let name = format!("public.{}", postgres::identifier(&self.table)?);
        query("SET LOCAL search_path TO pg_catalog, public, pg_temp").execute(&mut **tx).await
            .map_err(|cause| error("configure DbAdmin dataset session", cause))?;
        // A natural key is a business property and need not have an equivalent
        // UNIQUE index (nullable keys in particular). Serialize this short
        // batch with concurrent writers before inspecting or merging rows.
        query(&format!("LOCK TABLE {name} IN SHARE ROW EXCLUSIVE MODE")).execute(&mut **tx).await
            .map_err(|cause| error("lock DbAdmin dataset table", cause))?;
        let columns: Vec<String> = query_scalar(
            "SELECT a.attname::text
             FROM pg_catalog.pg_attribute a
             JOIN pg_catalog.pg_class c ON c.oid = a.attrelid
             JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace
             WHERE n.nspname = 'public' AND c.relname = $1 AND c.relkind IN ('r', 'p')
               AND a.attnum > 0 AND NOT a.attisdropped",
        ).bind(&self.table).fetch_all(&mut **tx).await
            .map_err(|cause| error("read public dataset columns", cause))?;
        if columns.is_empty() {
            return Err("DbAdmin datasets require a public PostgreSQL table".into());
        }
        let columns: BTreeMap<_, _> = columns.into_iter()
            .map(|column| postgres::identifier(&column).map(|name| (column, name)))
            .collect::<Result<_, _>>()?;
        for name in self.natural_key.iter().chain(self.update_columns.iter().flatten())
            .chain(self.rows.iter().flat_map(Map::keys))
        {
            if !columns.contains_key(name) {
                return Err(format!("unknown public dataset column {name:?}"));
            }
        }
        let key = self.natural_key.iter().map(|column| columns[column].clone()).collect();
        let table = Table { name, columns, key };
        let rows = serde_json::to_string(&self.rows).map_err(|_| "encode DbAdmin dataset rows")?;
        self.reject_ambiguous_keys(database, tx, &table, &rows).await?;

        // Rows with the same fields share statements without treating absent
        // fields as NULL. INSERT continues to use the table's defaults.
        let mut groups = BTreeMap::<Vec<&str>, Vec<&Map<String, Value>>>::new();
        for row in &self.rows {
            groups.entry(row.keys().map(String::as_str).collect()).or_default().push(row);
        }
        let wanted = table.wanted();
        let mut counts = Counts::default();
        for (fields, group) in groups {
            let payload = serde_json::to_string(&group).map_err(|_| "encode dataset row group")?;
            let mut assignments = Vec::new();
            let mut changes = Vec::new();
            for field in &fields {
                let owned = self.update_columns.as_ref().is_none_or(|columns| columns.iter().any(|name| name == field));
                if !owned || self.natural_key.iter().any(|key| key == field) {
                    continue;
                }
                let column = &table.columns[*field];
                let different = format!("pg_catalog.to_jsonb(dst.{column}) IS DISTINCT FROM pg_catalog.to_jsonb(src.{column})");
                if self.update_only_null {
                    changes.push(format!("(dst.{column} IS NULL AND {different})"));
                    assignments.push(format!("{column} = COALESCE(dst.{column}, src.{column})"));
                } else {
                    changes.push(different);
                    assignments.push(format!("{column} = src.{column}"));
                }
            }
            let historical = table.columns.contains_key("deleted_at");
            let restored = if historical { "prior.deleted_at IS NOT NULL" } else { "false" };
            if historical {
                changes.push("dst.deleted_at IS NOT NULL".into());
                assignments.push("deleted_at = NULL".into());
                if table.columns.contains_key("deleted_by") {
                    assignments.push("deleted_by = CASE WHEN dst.deleted_at IS NOT NULL THEN NULL ELSE dst.deleted_by END".into());
                }
            }
            if !changes.is_empty() {
                if table.columns.contains_key("updated_at") {
                    assignments.push("updated_at = pg_catalog.now()".into());
                }
                let statement = format!(
                    "WITH wanted AS MATERIALIZED ({wanted}), prior AS MATERIALIZED (
                         SELECT dst.* FROM {table_name} dst JOIN wanted src ON {matches} WHERE {changes}
                     ), modified AS (
                         UPDATE {table_name} dst SET {assignments}
                         FROM wanted src, prior WHERE {matches} AND {prior_matches}
                         RETURNING ({restored}) AS restored
                     )
                     SELECT count(*) AS updated, count(*) FILTER (WHERE restored) AS restored FROM modified",
                    table_name = table.name, matches = table.matches("dst", "src"),
                    prior_matches = table.matches("dst", "prior"),
                    changes = changes.join(" OR "), assignments = assignments.join(", "),
                );
                let result = query(&statement).bind(&payload).fetch_one(&mut **tx).await
                    .map_err(|cause| error("update DbAdmin dataset rows", cause))?;
                counts.updated += result.try_get::<i64, _>("updated")
                    .map_err(|cause| error("decode DbAdmin update count", cause))?;
                counts.restored += result.try_get::<i64, _>("restored")
                    .map_err(|cause| error("decode DbAdmin restoration count", cause))?;
            }
            let columns = fields.iter().map(|column| table.columns[*column].as_str()).collect::<Vec<_>>();
            let sources = columns.iter().map(|column| format!("src.{column}")).collect::<Vec<_>>();
            let statement = format!(
                "WITH wanted AS ({wanted})
                 INSERT INTO {table_name} ({columns}) SELECT {sources} FROM wanted src
                 WHERE NOT EXISTS (SELECT 1 FROM {table_name} dst WHERE {matches})",
                table_name = table.name, columns = columns.join(", "), sources = sources.join(", "),
                matches = table.matches("dst", "src"),
            );
            counts.inserted += query(&statement).bind(&payload).execute(&mut **tx).await
                .map_err(|cause| error("insert DbAdmin dataset rows", cause))?.rows_affected();
        }
        if self.delete_missing {
            let absent = format!("NOT EXISTS (SELECT 1 FROM wanted src WHERE {})", table.matches("dst", "src"));
            let statement = if table.columns.contains_key("deleted_at") {
                let mut assignments = vec!["deleted_at = pg_catalog.now()"];
                if table.columns.contains_key("deleted_by") {
                    assignments.push("deleted_by = NULL");
                }
                if table.columns.contains_key("updated_at") {
                    assignments.push("updated_at = pg_catalog.now()");
                }
                format!("WITH wanted AS ({wanted}) UPDATE {} dst SET {} WHERE dst.deleted_at IS NULL AND {absent}",
                        table.name, assignments.join(", "))
            } else {
                format!("WITH wanted AS ({wanted}) DELETE FROM {} dst WHERE {absent}", table.name)
            };
            counts.removed = query(&statement).bind(&rows).execute(&mut **tx).await
                .map_err(|cause| error("remove obsolete DbAdmin dataset rows", cause))?.rows_affected();
        }
        Ok(counts)
    }

    async fn reject_ambiguous_keys(
        &self, database: &Settings, tx: &mut Transaction<'_, Postgres>, table: &Table, rows: &str,
    ) -> Result<(), String> {
        // Check the typed natural key, not the spelling in JSON. For example
        // two different strings can denote the same UUID or timestamptz.
        if self.rows.is_empty() && !self.delete_missing {
            return Ok(());
        }
        let desired = table.grouped_keys("src");
        let existing = table.grouped_keys("dst");
        let wanted = table.wanted();
        let scope = if self.delete_missing {
            String::new()
        } else {
            format!("WHERE EXISTS (SELECT 1 FROM wanted src WHERE {})", table.matches("dst", "src"))
        };
        let sql = format!(
            "WITH wanted AS MATERIALIZED ({wanted})
             SELECT EXISTS (SELECT 1 FROM wanted src GROUP BY {desired} HAVING count(*) > 1)
                 OR EXISTS (SELECT 1 FROM {} dst {scope} GROUP BY {existing} HAVING count(*) > 1)",
            table.name,
        );
        if query_scalar::<_, bool>(&sql).bind(rows).fetch_one(&mut **tx).await
            .map_err(|error| format!("validate DbAdmin dataset natural keys: {}", database.diagnostic(&error)))?
        {
            return Err("duplicate dataset natural key in desired or existing rows".into());
        }
        Ok(())
    }
}
