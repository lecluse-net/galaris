use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};
use serde_json::Value;
use sqlx::PgConnection;

use super::{Row, encode_rows, insert_rows, insert_rowset};
use crate::core::dbadmin::{
    DbAdminError,
    ddl::{Ddl, Filters, Kind, Schema, qualified, search_path, valid_schema},
    driver::postgresql::{RowFormat, read_rows},
};

#[derive(Debug, Default, Deserialize, Serialize)]
#[serde(transparent)]
pub(super) struct Archive(Vec<Entry>);

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Entry {
    relation: Relation,
    data: Data,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize, sqlx::FromRow)]
#[serde(deny_unknown_fields)]
struct Relation {
    extension: String,
    extension_schema: String,
    version: String,
    schema: String,
    name: String,
    condition: Option<String>,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(tag = "kind", rename_all = "kebab-case", deny_unknown_fields)]
enum Data {
    Table { rows: Vec<Row> },
    Sequence { last_value: i64, is_called: bool },
}

#[derive(sqlx::FromRow)]
struct CatalogueEntry {
    #[sqlx(flatten)]
    relation: Relation,
    oid: i64,
    kind: String,
}

struct ConfigurationLoad<'a> {
    relation: &'a Relation,
    format: RowFormat,
    rows: &'a [Row],
    expected: Vec<String>,
}

impl Relation {
    fn key(&self) -> (&str, &str) {
        (&self.schema, &self.name)
    }

    fn qualified(&self) -> String {
        qualified(&self.schema, &self.name)
    }

    fn condition(&self) -> &str {
        self.condition.as_deref().unwrap_or_default()
    }

    fn valid(&self) -> bool {
        valid_schema(&self.schema)
            && valid_schema(&self.extension_schema)
            && [
                &self.schema,
                &self.extension_schema,
                &self.name,
                &self.extension,
            ]
            .into_iter()
            .all(|name| !name.is_empty() && name.len() <= 63 && !name.contains('\0'))
            && !self.version.is_empty()
            && !self.version.contains('\0')
            && self
                .condition
                .as_deref()
                .is_none_or(|value| !value.contains('\0'))
    }

    fn mismatch(&self) -> DbAdminError {
        DbAdminError::Plan(format!(
            "PostgreSQL extension configuration catalogue differs for {}",
            self.qualified()
        ))
    }
}

impl Archive {
    pub(super) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub(super) fn select(&mut self, filters: &Filters) {
        self.0.retain(|entry| {
            filters.selects_extension_configuration(
                &entry.relation.schema,
                &entry.relation.name,
                matches!(entry.data, Data::Sequence { .. }),
            )
        });
    }

    pub(super) fn validate(&self, ddl: &Ddl) -> Result<(), DbAdminError> {
        let mut selected = BTreeSet::new();
        let mut extensions = BTreeMap::new();
        for entry in &self.0 {
            let relation = &entry.relation;
            let extension = (&relation.extension_schema, &relation.version);
            if !relation.valid()
                || !selected.insert(relation.key())
                || extensions
                    .insert(&relation.extension, extension)
                    .is_some_and(|previous| previous != extension)
            {
                return Err(DbAdminError::Message(
                    "Invalid PostgreSQL extension configuration archive",
                ));
            }
            if ddl.schemas.iter().any(|(schema, contents)| {
                contents.objects.values().any(|object| {
                    object.kind == Kind::Extension
                        && object.name == relation.extension
                        && (schema != &relation.extension_schema
                            || object.definition != relation.version)
                })
            }) {
                return Err(relation.mismatch());
            }
        }
        Ok(())
    }

    pub(super) async fn validate_existing_extensions(
        &self,
        connection: &mut PgConnection,
    ) -> Result<(), DbAdminError> {
        if self.is_empty() {
            return Ok(());
        }
        let names = self
            .0
            .iter()
            .map(|entry| entry.relation.extension.clone())
            .collect::<Vec<_>>();
        let rows: Vec<(String, String, String)> = sqlx::query_as(
            "SELECT e.extname::text, n.nspname::text, e.extversion
             FROM pg_catalog.pg_extension e JOIN pg_catalog.pg_namespace n ON n.oid = e.extnamespace
             WHERE e.extname::text = ANY($1)",
        )
        .bind(&names)
        .fetch_all(connection)
        .await?;
        let installed: BTreeMap<_, _> = rows
            .into_iter()
            .map(|(name, schema, version)| (name, (schema, version)))
            .collect();
        for entry in &self.0 {
            let relation = &entry.relation;
            if installed
                .get(&relation.extension)
                .is_some_and(|(schema, version)| {
                    schema != &relation.extension_schema || version != &relation.version
                })
            {
                return Err(relation.mismatch());
            }
        }
        Ok(())
    }

    pub(super) fn allows_existing_schema(&self, schema: &str, contents: &Schema) -> bool {
        if self.is_empty() || !contents.has_objects() {
            return !contents.has_objects();
        }
        let mut ordinary = contents.clone();
        ordinary.objects.retain(|_, object| {
            object.kind != Kind::Extension
                || !self.0.iter().any(|entry| {
                    let relation = &entry.relation;
                    relation.extension_schema == schema && relation.extension == object.name
                })
        });
        !ordinary.has_objects()
    }

    pub(super) async fn save(
        connection: &mut PgConnection,
        schemas: &[String],
        filters: &Filters,
    ) -> Result<Self, DbAdminError> {
        let mut entries = Vec::new();
        for live in inspect(connection, schemas).await? {
            let relation = live.relation;
            if !filters.selects_extension_configuration(
                &relation.schema,
                &relation.name,
                live.kind == "S",
            ) {
                continue;
            }
            let data = match live.kind.as_str() {
                // Like pg_dump, an empty partitioned parent contributes no
                // data. Registered leaf partitions carry the physical rows.
                "p" => continue,
                "r" => {
                    search_path(connection, &relation.extension_schema).await?;
                    let format = RowFormat::inspect(connection, &relation.qualified()).await?;
                    Data::Table {
                        rows: configuration_rows(
                            connection, &relation, &format, relation.condition(),
                        ).await?,
                    }
                }
                "S" => {
                    let (last_value, is_called) = sqlx::query_as(sqlx::AssertSqlSafe(format!(
                        "SELECT last_value, is_called FROM {}",
                        relation.qualified(),
                    )))
                    .fetch_one(&mut *connection)
                    .await?;
                    Data::Sequence {
                        last_value,
                        is_called,
                    }
                }
                _ => {
                    return Err(DbAdminError::Plan(format!(
                        "Unsupported PostgreSQL extension configuration relation {}",
                        relation.qualified()
                    )));
                }
            };
            entries.push(Entry { relation, data });
        }
        Ok(Self(entries))
    }

    pub(super) async fn restore(&self, connection: &mut PgConnection) -> Result<(), DbAdminError> {
        if self.is_empty() {
            return Ok(());
        }
        let schemas: Vec<_> = self
            .0
            .iter()
            .map(|entry| entry.relation.schema.clone())
            .collect();
        // Check the catalogue before taking relation locks and then check it
        // again under those locks, so a concurrent rename cannot change the
        // relation selected by a qualified name.
        let first = self.match_catalogue(connection, &schemas).await?;
        for (entry, _) in &first {
            if matches!(entry.data, Data::Table { .. }) {
                sqlx::query(sqlx::AssertSqlSafe(format!(
                    "LOCK TABLE ONLY {} IN SHARE ROW EXCLUSIVE MODE",
                    entry.relation.qualified()
                )))
                .execute(&mut *connection)
                .await?;
            }
        }
        let selected = self.match_catalogue(connection, &schemas).await?;
        for ((entry, previous), (_, current)) in first.iter().zip(&selected) {
            if previous.oid != current.oid {
                return Err(entry.relation.mismatch());
            }
        }
        let mut tables = BTreeMap::new();
        for (entry, live) in &selected {
            if let Data::Table { rows } = &entry.data {
                tables.insert(live.oid, (&live.relation, rows.as_slice()));
            }
        }
        let groups = load_groups(connection, &tables).await?;
        let mut prepared = Vec::with_capacity(groups.len());
        for group in groups {
            let extension_schema = tables[&group[0]].0.extension_schema.as_str();
            // A statement spanning extensions must qualify their custom types.
            let insert_schema = if group.iter().all(|oid| tables[oid].0.extension_schema == extension_schema) {
                extension_schema
            } else {
                "pg_catalog"
            };
            let mut loads = Vec::with_capacity(group.len());
            for oid in group {
                let (relation, rows) = tables[&oid];
                search_path(connection, insert_schema).await?;
                let qualified = relation.qualified();
                let format = RowFormat::inspect(connection, &qualified).await?;
                let columns: BTreeSet<_> = format
                    .columns
                    .iter()
                    .filter(|column| !column.generated)
                    .map(|column| column.name.as_str())
                    .collect();
                if rows
                    .iter()
                    .any(|row| row.keys().map(String::as_str).collect::<BTreeSet<_>>() != columns)
                {
                    return Err(DbAdminError::Plan(format!(
                        "Backup rows do not match PostgreSQL extension configuration columns for {qualified}"
                    )));
                }
                search_path(connection, &relation.extension_schema).await?;
                let mut required = configuration_rows(connection, relation, &format, "").await?;
                required.extend_from_slice(rows);
                loads.push(ConfigurationLoad {
                    relation,
                    format,
                    rows,
                    expected: row_set(&required)?,
                });
            }
            prepared.push((insert_schema, loads));
        }
        for (insert_schema, loads) in &prepared {
            search_path(connection, insert_schema).await?;
            if let [load] = loads.as_slice() {
                let qualified = load.relation.qualified();
                insert_configuration_rows(connection, &qualified, load)
                    .await
                    .map_err(|error| {
                        DbAdminError::Plan(format!(
                            "Could not restore PostgreSQL extension configuration {qualified}: {error}"
                        ))
                    })?;
            } else {
                insert_cycle(connection, loads).await?;
            }
        }
        for load in prepared.into_iter().flat_map(|(_, loads)| loads) {
            search_path(connection, &load.relation.extension_schema).await?;
            let actual = configuration_rows(connection, load.relation, &load.format, "").await?;
            if row_set(&actual)? != load.expected {
                return Err(DbAdminError::Plan(format!(
                    "Restoring PostgreSQL extension configuration changed unexpected rows in {}",
                    load.relation.qualified(),
                )));
            }
            let condition = load.relation.condition();
            if load.rows.is_empty() || condition.trim().is_empty() {
                continue;
            }
            // The extension's filter can depend on other tables loaded by this
            // archive. Check the imported rows against its final meaning.
            let filtered = configuration_rows(connection, load.relation, &load.format, condition).await?;
            let filtered = row_set(&filtered)?;
            if !contains_rows(&filtered, &row_set(load.rows)?) {
                return Err(DbAdminError::Plan(format!(
                    "Restored rows differ from PostgreSQL extension configuration for {}",
                    load.relation.qualified(),
                )));
            }
        }
        for (entry, live) in selected {
            if let Data::Sequence {
                last_value,
                is_called,
            } = &entry.data
            {
                let relation = live.relation.qualified();
                // RESTART is transactional. setval changes the newly rewritten
                // sequence, so rollback preserves the old sequence state.
                sqlx::query(sqlx::AssertSqlSafe(format!(
                    "ALTER SEQUENCE {relation} RESTART WITH {last_value}"
                )))
                .execute(&mut *connection)
                .await?;
                let same_oid: bool =
                    sqlx::query_scalar("SELECT $1::text::regclass::oid::bigint = $2")
                        .bind(&relation)
                        .bind(live.oid)
                        .fetch_one(&mut *connection)
                        .await?;
                if !same_oid {
                    return Err(live.relation.mismatch());
                }
                sqlx::query("SELECT pg_catalog.setval($1::bigint::oid::regclass, $2, $3)")
                    .bind(live.oid)
                    .bind(last_value)
                    .bind(is_called)
                    .execute(&mut *connection)
                    .await?;
            }
        }
        Ok(())
    }

    async fn match_catalogue(
        &self,
        connection: &mut PgConnection,
        schemas: &[String],
    ) -> Result<Vec<(&Entry, CatalogueEntry)>, DbAdminError> {
        let mut available = inspect(connection, schemas)
            .await?
            .into_iter()
            .map(|entry| {
                (
                    (entry.relation.schema.clone(), entry.relation.name.clone()),
                    entry,
                )
            })
            .collect::<BTreeMap<_, _>>();
        self.0
            .iter()
            .map(|entry| {
                let key = (entry.relation.schema.clone(), entry.relation.name.clone());
                let live = available
                    .remove(&key)
                    .ok_or_else(|| entry.relation.mismatch())?;
                let kind = match entry.data {
                    Data::Table { .. } => "r",
                    Data::Sequence { .. } => "S",
                };
                if live.relation != entry.relation || live.kind != kind {
                    return Err(entry.relation.mismatch());
                }
                Ok((entry, live))
            })
            .collect()
    }
}

async fn inspect(
    connection: &mut PgConnection,
    schemas: &[String],
) -> Result<Vec<CatalogueEntry>, DbAdminError> {
    if schemas.is_empty() {
        return Ok(Vec::new());
    }
    Ok(sqlx::query_as(
        "SELECT e.extname::text AS extension, ens.nspname::text AS extension_schema,
            e.extversion AS version, n.nspname::text AS schema, c.relname::text AS name,
            config.condition, c.oid::bigint AS oid, c.relkind::text AS kind
         FROM pg_catalog.pg_extension e
         JOIN pg_catalog.pg_namespace ens ON ens.oid = e.extnamespace
         CROSS JOIN LATERAL unnest(e.extconfig, e.extcondition) AS config(oid, condition)
         JOIN pg_catalog.pg_class c ON c.oid = config.oid
         JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace
         WHERE n.nspname::text = ANY($1)
           AND EXISTS (
               SELECT FROM pg_catalog.pg_depend d WHERE d.classid = 'pg_catalog.pg_class'::regclass
                 AND d.objid = c.oid AND d.objsubid = 0 AND d.deptype = 'e'
                 AND d.refclassid = 'pg_catalog.pg_extension'::regclass AND d.refobjid = e.oid
           )
         ORDER BY n.nspname COLLATE \"C\", c.relname COLLATE \"C\"",
    )
    .bind(schemas)
    .fetch_all(connection)
    .await?)
}

async fn configuration_rows(
    connection: &mut PgConnection,
    live: &Relation,
    format: &RowFormat,
    condition: &str,
) -> Result<Vec<Row>, DbAdminError> {
    let projection = format.expression(&live.name);
    let relation = live.qualified();
    let mut rows = read_rows(
        connection,
        &format!("SELECT {projection} FROM ONLY {relation} {condition}"),
        &[],
    )
    .await
    .map_err(|error| {
        DbAdminError::Plan(format!(
            "Could not read PostgreSQL extension configuration {relation}: {error}"
        ))
    })?;
    for row in &mut rows {
        row.retain(|name, _| format.column(name).is_some_and(|column| !column.generated));
    }
    Ok(rows)
}

fn row_set(rows: &[Row]) -> Result<Vec<String>, DbAdminError> {
    let mut encoded = rows
        .iter()
        .map(|row| {
            let mut row = Value::Object(row.clone());
            row.sort_all_objects();
            serde_json::to_string(&row).map_err(|_| {
                DbAdminError::Message("Could not encode PostgreSQL extension configuration")
            })
        })
        .collect::<Result<Vec<_>, _>>()?;
    encoded.sort_unstable();
    Ok(encoded)
}

fn contains_rows(actual: &[String], required: &[String]) -> bool {
    let mut actual = actual.iter();
    required
        .iter()
        .all(|row| actual.by_ref().find(|candidate| *candidate >= row) == Some(row))
}

async fn load_groups(
    connection: &mut PgConnection,
    tables: &BTreeMap<i64, (&Relation, &[Row])>,
) -> Result<Vec<Vec<i64>>, DbAdminError> {
    let mut ids = Vec::new();
    let mut order = Vec::new();
    for (&oid, (_, rows)) in tables {
        if rows.is_empty() {
            order.push(vec![oid]);
        } else {
            ids.push(oid);
        }
    }
    if ids.len() < 2 {
        order.extend(ids.into_iter().map(|oid| vec![oid]));
        return Ok(order);
    }
    // Mutually reachable tables form a single load group. Its dependencies
    // only include other groups, so the resulting graph is acyclic.
    let membership: Vec<(i64, i64, Vec<i64>)> = sqlx::query_as(
        "WITH RECURSIVE edges(child, parent) AS (
            SELECT conrelid::bigint, confrelid::bigint FROM pg_catalog.pg_constraint
            WHERE contype = 'f' AND conrelid <> confrelid
              AND conrelid::bigint = ANY($1) AND confrelid::bigint = ANY($1)
         ), reachable(origin, node) AS (
            SELECT oid, oid FROM pg_catalog.unnest($1::bigint[]) AS source(oid)
            UNION
            SELECT r.origin, e.parent FROM reachable r JOIN edges e ON e.child = r.node
         ), membership AS (
            SELECT r.origin AS relation, min(r.node) AS component
            FROM reachable r JOIN reachable reverse
              ON reverse.origin = r.node AND reverse.node = r.origin
            GROUP BY r.origin
         )
         SELECT m.relation, m.component, ARRAY (
            SELECT DISTINCT p.component FROM edges e JOIN membership p ON p.relation = e.parent
            WHERE e.child = m.relation AND p.component <> m.component
         ) FROM membership m ORDER BY m.relation",
    )
    .bind(&ids)
    .fetch_all(connection)
    .await?;
    let mut pending = BTreeMap::<i64, (Vec<i64>, BTreeSet<i64>)>::new();
    for (relation, component, dependencies) in membership {
        let (members, parents) = pending.entry(component).or_default();
        members.push(relation);
        parents.extend(dependencies);
    }
    while !pending.is_empty() {
        let Some((&next, _)) = pending
            .iter()
            .find(|(_, (_, dependencies))| dependencies.is_empty())
        else {
            return Err(DbAdminError::Message(
                "Could not order PostgreSQL extension configuration load groups",
            ));
        };
        let (members, _) = pending.remove(&next).expect("selected group still exists");
        for (_, dependencies) in pending.values_mut() {
            dependencies.remove(&next);
        }
        order.push(members);
    }
    Ok(order)
}

async fn insert_configuration_rows(
    connection: &mut PgConnection,
    relation: &str,
    load: &ConfigurationLoad<'_>,
) -> Result<(), DbAdminError> {
    let Some(first) = load.rows.first() else {
        return Ok(());
    };
    if first.is_empty() {
        return insert_rows(connection, relation, load.rows).await;
    }
    // Every row has the same columns. Keep one statement even when JSON keys
    // appear in a different order, so immediate self-references can resolve.
    let statement = insert_rowset(relation, &load.format, first, 1)?;
    sqlx::query(sqlx::AssertSqlSafe(statement.as_str()))
        .bind(encode_rows(load.rows)?)
        .execute(connection)
        .await?;
    Ok(())
}

async fn insert_cycle(
    connection: &mut PgConnection,
    loads: &[ConfigurationLoad<'_>],
) -> Result<(), DbAdminError> {
    let mut statements = Vec::new();
    let mut bindings = Vec::new();
    let relations: Vec<_> = loads.iter().map(|load| load.relation.qualified()).collect();
    for (load, relation) in loads.iter().zip(&relations) {
        if load.rows[0].is_empty() {
            for _ in load.rows {
                statements.push(format!("INSERT INTO {relation} DEFAULT VALUES"));
            }
        } else {
            bindings.push(encode_rows(load.rows)?);
            statements.push(insert_rowset(
                relation,
                &load.format,
                &load.rows[0],
                bindings.len(),
            )?);
        }
    }
    // Immediate foreign keys are checked at the end of the statement.
    // A data-modifying CTE per table makes all rows in the cycle available to them.
    let ctes = statements
        .iter()
        .enumerate()
        .map(|(index, statement)| format!("configuration_{index} AS ({statement})"))
        .collect::<Vec<_>>()
        .join(", ");
    let statement = format!("WITH {ctes} SELECT 1");
    let mut query = sqlx::query(sqlx::AssertSqlSafe(statement.as_str()));
    for rows in bindings {
        query = query.bind(rows);
    }
    query.execute(connection).await.map_err(|error| {
        DbAdminError::Plan(format!(
            "Could not restore cyclic PostgreSQL extension configuration for {}: {}",
            relations.join(", "),
            DbAdminError::from(error),
        ))
    })?;
    Ok(())
}
