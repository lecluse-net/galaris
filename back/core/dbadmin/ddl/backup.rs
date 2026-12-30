use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use sqlx::{Connection, PgConnection};

use super::{
    Ddl, Filters, Kind, Table, ident, inspect, large_objects, qualified, search_path, valid_schema,
};
use crate::core::dbadmin::{
    DbAdminError, LOCK_KEY,
    driver::postgresql::{self, RowFormat, ValueFormat},
};

type Row = Map<String, Value>;

mod extension_configuration;

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Backup {
    ddl: Ddl,
    records: BTreeMap<String, BTreeMap<String, Vec<Row>>>,
    sequences: BTreeMap<String, SequenceState>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    transformed_tables: BTreeMap<String, BTreeSet<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    large_objects: Option<large_objects::Archive>,
    #[serde(default, skip_serializing_if = "extension_configuration::Archive::is_empty")]
    extension_configuration: extension_configuration::Archive,
}

pub type BackupTransforms = BTreeMap<String, BTreeMap<String, String>>;

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct SequenceState {
    last_value: i64,
    is_called: bool,
}

impl Backup {
    pub async fn save(
        connection: &mut PgConnection,
        schemas: &[String],
        filters: Filters,
        transforms: &BackupTransforms,
        include_large_objects: bool,
    ) -> Result<Self, DbAdminError> {
        if (schemas.is_empty() && !include_large_objects)
            || schemas.iter().any(|name| !valid_schema(name))
        {
            return Err(DbAdminError::Message(
                "Specify one or more user schemas or opt in to backing up large objects",
            ));
        }
        if schemas.is_empty() && !filters.is_default() {
            return Err(DbAdminError::Message(
                "Backup schema filters require at least one source schema",
            ));
        }
        let mut transaction = connection.begin().await?;
        sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ READ ONLY")
            .execute(&mut *transaction)
            .await?;
        // PostgreSQL raises if a policy would otherwise hide rows from the
        // backup role. A successful export therefore contains all rows.
        sqlx::query("SET LOCAL row_security = off")
            .execute(&mut *transaction)
            .await?;
        sqlx::query("SELECT pg_advisory_xact_lock($1)")
            .bind(LOCK_KEY)
            .execute(&mut *transaction)
            .await?;
        let mut ddl = if schemas.is_empty() {
            Ddl::default()
        } else {
            inspect(&mut transaction, schemas).await?
        };
        if schemas.iter().any(|name| !ddl.schemas.contains_key(name)) {
            return Err(DbAdminError::Message(
                "One or more requested backup schemas do not exist",
            ));
        }
        let known_transforms = ddl.transforms.keys().cloned().collect();
        filter_backup(&mut ddl, filters.clone());
        super::transform::check_backup_dependencies(&mut transaction, &known_transforms, &ddl).await?;
        validate_transforms(&ddl, transforms)?;
        let selected_schemas = ddl.schemas.keys().cloned().collect::<Vec<_>>();
        check_supported(&mut transaction, &selected_schemas).await?;
        reject_remote_refresh(&mut transaction, &ddl).await?;
        let value_format = ValueFormat::use_portable_settings(&mut transaction).await?;
        let extension_configuration = extension_configuration::Archive::save(
            &mut transaction, schemas, &filters,
        ).await?;
        if !schemas.is_empty() && ddl.schemas.is_empty() && extension_configuration.is_empty() {
            return Err(DbAdminError::Message(
                "No PostgreSQL objects matched the backup filters",
            ));
        }
        extension_configuration.validate(&ddl)?;
        let mut records = BTreeMap::new();
        let mut transformed_tables = BTreeMap::<String, BTreeSet<String>>::new();
        for (schema, contents) in &ddl.schemas {
            let mut rows_by_table = BTreeMap::new();
            for (name, table) in &contents.tables {
                if table.foreign.is_some() {
                    continue;
                }
                let relation = qualified(schema, name);
                let generated: BTreeSet<_> = table
                    .columns
                    .iter()
                    .filter(|column| column.generated)
                    .map(|column| &column.name)
                    .collect();
                let record = RowFormat::inspect(&mut transaction, &relation)
                    .await?
                    .expression("row");
                let rows: Vec<String> =
                    sqlx::query_scalar(sqlx::AssertSqlSafe(format!("SELECT {record} FROM ONLY {relation} AS row")))
                        .fetch_all(&mut *transaction)
                        .await?;
                let mut rows = rows
                    .into_iter()
                    .map(|row| {
                        let mut row: Row = serde_json::from_str(&row).map_err(|_| {
                            DbAdminError::Message("Invalid row in PostgreSQL backup")
                        })?;
                        row.retain(|name, _| !generated.contains(name));
                        Ok(row)
                    })
                    .collect::<Result<Vec<_>, DbAdminError>>()?;
                if let Some(query) = transforms.get(schema).and_then(|tables| tables.get(name)) {
                    search_path(&mut transaction, schema).await?;
                    rows = transform_rows(&mut transaction, &relation, table, &rows, query).await?;
                    transformed_tables
                        .entry(schema.clone())
                        .or_default()
                        .insert(name.clone());
                }
                rows_by_table.insert(name.clone(), rows);
            }
            records.insert(schema.clone(), rows_by_table);
        }
        value_format.restore(&mut transaction).await?;
        let mut sequences = BTreeMap::new();
        for sequence in sequence_names(&ddl) {
            let (last_value, is_called) =
                sqlx::query_as(sqlx::AssertSqlSafe(format!("SELECT last_value, is_called FROM {sequence}")))
                    .fetch_one(&mut *transaction)
                    .await?;
            sequences.insert(
                sequence,
                SequenceState {
                    last_value,
                    is_called,
                },
            );
        }
        let large_objects = if include_large_objects {
            Some(large_objects::save(&mut transaction).await?)
        } else {
            None
        };
        transaction.commit().await?;
        Ok(Self {
            ddl,
            records,
            sequences,
            transformed_tables,
            large_objects,
            extension_configuration,
        })
    }

    pub fn select(
        mut self,
        filters: Filters,
        include_large_objects: bool,
    ) -> Result<Self, DbAdminError> {
        if filters.is_default() {
            return Ok(self);
        }
        self.validate()?;
        if !include_large_objects {
            self.large_objects = None;
        }
        self.extension_configuration.select(&filters);
        filter_backup(&mut self.ddl, filters);
        if self.ddl.schemas.is_empty()
            && self.large_objects.is_none()
            && self.extension_configuration.is_empty()
        {
            return Err(DbAdminError::Message(
                "No PostgreSQL objects matched the backup filters",
            ));
        }
        self.records.retain(|schema, rows| {
            let Some(contents) = self.ddl.schemas.get(schema) else {
                return false;
            };
            rows.retain(|table, _| contents.tables.contains_key(table));
            true
        });
        self.transformed_tables.retain(|schema, tables| {
            let Some(rows) = self.records.get(schema) else {
                return false;
            };
            tables.retain(|table| rows.contains_key(table));
            !tables.is_empty()
        });
        let sequences = sequence_names(&self.ddl);
        self.sequences
            .retain(|sequence, _| sequences.contains(sequence));
        Ok(self)
    }

    fn validate(&self) -> Result<(), DbAdminError> {
        super::trigger_clones::validate(&self.ddl)?;
        let access_method_references = super::access_method::references(&self.ddl.schemas);
        if (self.ddl.schemas.is_empty()
            && (self.large_objects.is_none() && self.extension_configuration.is_empty()
                || self.ddl != Ddl::default()))
            || self.ddl.schemas.keys().any(|name| !valid_schema(name))
            || self.ddl.is_filtered()
            || !self.ddl.remove_schemas.is_empty()
            || !self.ddl.renames.is_empty()
            || !self.ddl.migrations.is_empty()
            || !self.ddl.datasets.is_empty()
            || !self.ddl.enum_mappings.is_empty()
            || !self.ddl.listeners.is_empty()
            || self.ddl.foreign_data.has_removals()
            || !self.ddl.remove_casts.is_empty()
            || !self.ddl.remove_transforms.is_empty()
            || self.ddl.transforms.values().any(|transform| {
                !super::transform::within(transform, &self.ddl.schemas)
                    || !super::transform::archive_language_within(transform, &self.ddl)
            })
            || !self.ddl.remove_access_methods.is_empty()
            || self.ddl.access_methods.iter().any(|(name, method)| {
                !access_method_references.contains(name.as_str())
                    && !method.has_handler(&self.ddl.schemas)
            })
            || !self.ddl.remove_publications.is_empty()
            || !self.ddl.subscriptions.is_empty()
            || !self.ddl.remove_subscriptions.is_empty()
            || !self.ddl.event_triggers.is_empty()
            || !self.ddl.remove_event_triggers.is_empty()
            || !self.ddl.remove_languages.is_empty()
            || self
                .ddl
                .languages
                .iter()
                .any(|(name, language)| !Ddl::includes_language(&self.ddl.transforms, &self.ddl.schemas, name, language))
            || self.ddl.default_privileges.is_some()
            || self
                .ddl
                .casts
                .values()
                .any(|cast| !super::cast::within(cast, &self.ddl.schemas))
            || self
                .ddl
                .publications
                .values()
                .any(|publication| !publication.within(&self.ddl.schemas, true))
            || self.records.keys().ne(self.ddl.schemas.keys())
            || self.sequences.keys().ne(sequence_names(&self.ddl).iter())
        {
            return Err(DbAdminError::Message("Invalid PostgreSQL backup contents"));
        }
        super::publication::validate(&self.ddl)?;
        super::cast::validate(&self.ddl)?;
        super::transform::validate(&self.ddl)?;
        super::access_method::validate(&self.ddl)?;
        self.extension_configuration.validate(&self.ddl)?;
        super::language::validate(&self.ddl)?;
        if let Some(objects) = &self.large_objects {
            large_objects::validate(objects)?;
        }
        for (schema, contents) in &self.ddl.schemas {
            let records = &self.records[schema];
            if records.keys().ne(contents
                .tables
                .iter()
                .filter(|(_, table)| table.foreign.is_none())
                .map(|(name, _)| name))
            {
                return Err(DbAdminError::Message(
                    "Backup has missing or extra table records",
                ));
            }
        }
        if self.transformed_tables.iter().any(|(schema, tables)| {
            self.records.get(schema).is_none_or(|records| {
                tables.is_empty() || tables.iter().any(|name| !records.contains_key(name))
            })
        }) {
            return Err(DbAdminError::Message(
                "Invalid transformed table metadata in PostgreSQL backup",
            ));
        }
        Ok(())
    }

    pub async fn restore(
        &self,
        connection: &mut PgConnection,
        transforms: &BackupTransforms,
    ) -> Result<(), DbAdminError> {
        self.validate()?;
        validate_transforms(&self.ddl, transforms)?;
        let mut transformed_tables = self.transformed_tables.clone();
        for (schema, tables) in transforms.iter().filter(|(_, tables)| !tables.is_empty()) {
            transformed_tables
                .entry(schema.clone())
                .or_default()
                .extend(tables.keys().cloned());
        }
        let schemas: Vec<_> = self.ddl.schemas.keys().cloned().collect();
        let mut transaction = connection.begin().await?;
        super::use_standard_array_literals(&mut transaction).await?;
        sqlx::query("SELECT pg_advisory_xact_lock($1)")
            .bind(LOCK_KEY)
            .execute(&mut *transaction)
            .await?;
        self.extension_configuration.validate_existing_extensions(&mut transaction).await?;
        let before = if schemas.is_empty() {
            None
        } else {
            check_supported(&mut transaction, &schemas).await?;
            let before = inspect(&mut transaction, &schemas).await?;
            super::publication::validate_restore(&before, &self.ddl)?;
            super::access_method::validate_restore(&before, &self.ddl)?;
            if before.schemas.iter().any(|(schema, contents)| {
                !self.extension_configuration.allows_existing_schema(schema, contents)
            }) {
                return Err(DbAdminError::Message(
                    "Backup restore requires absent or empty target schemas",
                ));
            }
            Some(before)
        };
        if let Some(objects) = &self.large_objects {
            large_objects::restore(&mut transaction, objects).await?;
        }
        let Some(before) = before else {
            let value_format = ValueFormat::use_portable_settings(&mut transaction).await?;
            self.extension_configuration.restore(&mut transaction).await?;
            value_format.restore(&mut transaction).await?;
            transaction.commit().await?;
            return Ok(());
        };

        let mut unpopulated = self.ddl.clone();
        let mut populate_views = false;
        for schema in unpopulated.schemas.values_mut() {
            for object in schema.objects.values_mut() {
                if object.kind == Kind::MaterializedView {
                    populate_views |= !object.materialized_unpopulated;
                    object.materialized_unpopulated = true;
                }
            }
        }
        // Load rows before creating constraints, views and triggers. PostgreSQL
        // checks foreign keys once the referenced tables have received all rows.
        let mut structures = unpopulated.clone();
        for schema in structures.schemas.values_mut() {
            schema.clear_database_access();
        }
        let mut expansion = structures.clone();
        expansion.publications.clear();
        expansion.partition_trigger_clones.clear();
        for schema in expansion.schemas.values_mut() {
            schema.incomplete_partition_indexes.clear();
            for table in schema.tables.values_mut() {
                table.row_security = Default::default();
                table.replica_identity = Default::default();
                table.partition_index_tablespaces.clear();
            }
            let tables = &schema.tables;
            schema.objects.retain(|_, object| {
                matches!(
                    object.kind,
                    Kind::Extension
                        | Kind::ShellType
                        | Kind::BaseType
                        | Kind::Collation
                        | Kind::Conversion
                        | Kind::Domain
                        | Kind::CompositeType
                        | Kind::RangeType
                        | Kind::Sequence
                        | Kind::Function
                        | Kind::Procedure
                        | Kind::Aggregate
                        | Kind::TextSearchParser
                        | Kind::TextSearchTemplate
                        | Kind::TextSearchDictionary
                        | Kind::TextSearchConfiguration
                ) || object
                    .parent
                    .as_ref()
                    .and_then(|parent| tables.get(parent))
                    .is_some_and(|table| super::inheritance::inline_check(table, object))
            });
        }
        sqlx::query("SET LOCAL check_function_bodies = off")
            .execute(&mut *transaction)
            .await?;
        super::plan::compare(&before, &expansion, false)
            .apply(&mut transaction)
            .await?;
        // Use the archived sequence positions before evaluating defaults in
        // transformed rows. For an exact restore they are set after loading.
        if !transformed_tables.is_empty() {
            self.restore_sequences(&mut transaction).await?;
        }
        let value_format = ValueFormat::use_portable_settings(&mut transaction).await?;
        for (schema, contents) in &self.ddl.schemas {
            search_path(&mut transaction, schema).await?;
            for (name, table) in &contents.tables {
                if table.foreign.is_some() {
                    continue;
                }
                let relation = qualified(schema, name);
                let rows = &self.records[schema][name];
                let archived_transform = self
                    .transformed_tables
                    .get(schema)
                    .is_some_and(|tables| tables.contains(name));
                validate_rows(table, rows, archived_transform)?;
                if let Some(query) = transforms.get(schema).and_then(|tables| tables.get(name)) {
                    let rows =
                        transform_rows(&mut transaction, &relation, table, rows, query).await?;
                    insert_rows(&mut transaction, &relation, &rows).await?;
                } else {
                    insert_rows(&mut transaction, &relation, rows).await?;
                }
            }
        }
        self.extension_configuration.restore(&mut transaction).await?;
        value_format.restore(&mut transaction).await?;
        let current = inspect(&mut transaction, &schemas).await?;
        super::plan::compare(&current, &structures, false)
            .apply(&mut transaction)
            .await?;
        if populate_views {
            // REFRESH evaluates queries with the view's owner. Install its
            // final owner and all access needed by its query before populating.
            let current = inspect(&mut transaction, &schemas).await?;
            super::plan::compare(&current, &unpopulated, false)
                .apply(&mut transaction)
                .await?;
            reject_remote_refresh(&mut transaction, &self.ddl).await?;
            let current = inspect(&mut transaction, &schemas).await?;
            super::plan::compare(&current, &self.ddl, false)
                .apply(&mut transaction)
                .await?;
        }
        if transformed_tables.is_empty() {
            self.restore_sequences(&mut transaction).await?;
        } else {
            let tables = transformed_tables
                .iter()
                .flat_map(|(schema, names)| names.iter().map(|name| qualified(schema, name)))
                .collect::<Vec<_>>();
            let sequences = self.sequences.keys().cloned().collect::<Vec<_>>();
            super::super::maintenance::repair_transformed_sequences(
                &mut transaction,
                &sequences,
                &tables,
            )
            .await?;
        }
        let mut current = inspect(&mut transaction, &schemas).await?;
        if !populate_views {
            super::plan::compare(&current, &self.ddl, false)
                .apply(&mut transaction)
                .await?;
            current = inspect(&mut transaction, &schemas).await?;
        }
        super::inheritance::verified(&current, &self.ddl)?;
        if !super::plan::compare(&current, &self.ddl, false).is_empty() {
            return Err(DbAdminError::Message(
                "Restored PostgreSQL schema did not converge",
            ));
        }
        transaction.commit().await?;
        Ok(())
    }

    async fn restore_sequences(&self, connection: &mut PgConnection) -> Result<(), DbAdminError> {
        for (name, state) in &self.sequences {
            sqlx::query("SELECT setval($1::text::regclass, $2, $3)")
                .bind(name)
                .bind(state.last_value)
                .bind(state.is_called)
                .execute(&mut *connection)
                .await?;
        }
        Ok(())
    }
}

fn filter_backup(ddl: &mut Ddl, filters: Filters) {
    if filters.is_default() {
        filters.apply_foreign_data(ddl, false);
        ddl.restrict_casts();
        ddl.restrict_transforms();
        ddl.restrict_access_methods();
        ddl.restrict_languages();
        ddl.restrict_transform_languages();
        ddl.restrict_publications(true);
        ddl.subscriptions.clear();
        ddl.event_triggers.clear();
        ddl.default_privileges = None;
        return;
    }
    let restrict_tables = filters.restricts_schemas_or_tables();
    // Keep language dependencies implied by the selected routines unless the
    // caller explicitly filters them. The closure check below excludes both
    // detached languages and handlers outside the archive.
    let languages = (!filters.selects_languages()).then(|| std::mem::take(&mut ddl.languages));
    ddl.filter_export(filters, false);
    if let Some(languages) = languages {
        ddl.languages = languages;
    }
    if restrict_tables {
        retain_table_objects(ddl);
    }
    ddl.restrict_casts();
    ddl.restrict_transforms();
    ddl.restrict_access_methods();
    ddl.restrict_languages();
    ddl.restrict_transform_languages();
    if ddl.schemas.is_empty() {
        *ddl = Ddl::default();
    }
    // The archive stores resolved objects independently of the destination.
    ddl.filters = Filters::default();
}

fn validate_transforms(ddl: &Ddl, transforms: &BackupTransforms) -> Result<(), DbAdminError> {
    for (schema, tables) in transforms {
        for (name, query) in tables {
            if !ddl
                .schemas
                .get(schema)
                .and_then(|schema| schema.tables.get(name))
                .is_some_and(|table| table.foreign.is_none())
                || !postgresql::is_scalar_select(query)
            {
                let relation = qualified(schema, name);
                return Err(DbAdminError::Plan(format!(
                    "Backup transform for {relation} requires a selected local table and a scalar SELECT"
                )));
            }
        }
    }
    Ok(())
}

fn validate_rows(table: &Table, rows: &[Row], allow_defaults: bool) -> Result<(), DbAdminError> {
    let columns = table
        .columns
        .iter()
        .filter(|column| !column.generated)
        .map(|column| &column.name)
        .collect::<BTreeSet<_>>();
    if rows.iter().any(|row| {
        (!allow_defaults && row.len() != columns.len())
            || row.keys().any(|key| !columns.contains(key))
    }) {
        return Err(DbAdminError::Message(
            "Backup row columns do not match the table definition",
        ));
    }
    Ok(())
}

fn encode_rows(rows: &[Row]) -> Result<String, DbAdminError> {
    serde_json::to_string(rows)
        .map_err(|_| DbAdminError::Message("Could not encode PostgreSQL backup records"))
}

async fn transform_rows(
    connection: &mut PgConnection,
    relation: &str,
    table: &Table,
    rows: &[Row],
    query: &str,
) -> Result<Vec<Row>, DbAdminError> {
    let rows = postgresql::transform_rows(connection, rows, query)
        .await
        .map_err(|error| {
            DbAdminError::Plan(format!("Backup transform for {relation} failed: {error}"))
        })?;
    validate_rows(table, &rows, true)?;
    Ok(rows)
}

async fn insert_rows(
    connection: &mut PgConnection,
    relation: &str,
    rows: &[Row],
) -> Result<(), DbAdminError> {
    if rows.is_empty() {
        return Ok(());
    }
    let format = RowFormat::inspect(connection, relation).await?;
    // Group consecutive rows with the same fields so PostgreSQL applies its
    // defaults to omitted columns, in the order stored in the archive.
    for batch in rows.chunk_by(|left, right| left.keys().eq(right.keys())) {
        if batch[0].is_empty() {
            for _ in batch {
                sqlx::query(sqlx::AssertSqlSafe(format!("INSERT INTO {relation} DEFAULT VALUES")))
                    .execute(&mut *connection)
                    .await?;
            }
        } else {
            let statement = insert_rowset(relation, &format, &batch[0], 1)?;
            sqlx::query(sqlx::AssertSqlSafe(statement.as_str()))
                .bind(encode_rows(batch)?)
                .execute(&mut *connection)
                .await?;
        }
    }
    Ok(())
}

fn insert_rowset(
    relation: &str,
    format: &RowFormat,
    sample: &Row,
    parameter: usize,
) -> Result<String, DbAdminError> {
    let fields = sample
        .keys()
        .map(|column| ident(column))
        .collect::<Vec<_>>()
        .join(", ");
    let types = format.record_fields(sample.keys().map(String::as_str))?;
    Ok(format!(
        "INSERT INTO {relation} ({fields}) OVERRIDING SYSTEM VALUE
        SELECT {fields} FROM pg_catalog.jsonb_to_recordset(${parameter}::text::jsonb) AS incoming({types})"
    ))
}

fn retain_table_objects(ddl: &mut Ddl) {
    let tables: BTreeMap<_, BTreeSet<_>> = ddl
        .schemas
        .iter()
        .map(|(name, contents)| (name.clone(), contents.tables.keys().cloned().collect()))
        .collect();
    for (schema, contents) in &mut ddl.schemas {
        contents.objects.retain(|_, object| {
            let owner_schema = object.parent_schema.as_ref().unwrap_or(schema);
            object.owning_table().is_none_or(|table| {
                tables
                    .get(owner_schema)
                    .is_none_or(|names| names.contains(table))
            })
        });
        contents.restrict_relation_access();
        contents.restrict_partition_index_topology();
    }
    ddl.schemas.retain(|_, schema| {
        schema.access.is_some() || schema.default_privileges.is_some() || schema.has_objects()
    });
}

async fn reject_remote_refresh(
    connection: &mut PgConnection,
    ddl: &Ddl,
) -> Result<(), DbAdminError> {
    let populated = ddl
        .schemas
        .iter()
        .flat_map(|(schema, contents)| {
            contents
                .objects
                .values()
                .filter(|object| {
                    object.kind == Kind::MaterializedView && !object.materialized_unpopulated
                })
                .map(move |object| qualified(schema, &object.name))
        })
        .collect::<Vec<_>>();
    if populated.is_empty() {
        return Ok(());
    }
    let remote: bool = sqlx::query_scalar(
        "WITH RECURSIVE links(origin, dependency) AS (
           SELECT r.ev_class, d.refobjid FROM pg_rewrite r JOIN pg_depend d
             ON d.classid = 'pg_rewrite'::regclass AND d.objid = r.oid AND d.refclassid = 'pg_class'::regclass
           UNION
           SELECT inhparent, inhrelid FROM pg_inherits
         ), descendants(relation) AS (
           SELECT view_name::regclass::oid FROM unnest($1::text[]) AS view_name
           UNION
           SELECT links.dependency FROM descendants JOIN links ON links.origin = descendants.relation
         )
         SELECT EXISTS (SELECT FROM descendants JOIN pg_class c ON c.oid = relation WHERE c.relkind = 'f')",
    ).bind(populated).fetch_one(connection).await?;
    if remote {
        return Err(DbAdminError::Message(
            "The backup would refresh a materialized view that depends on a foreign table",
        ));
    }
    Ok(())
}

fn sequence_names(ddl: &Ddl) -> BTreeSet<String> {
    let mut names = BTreeSet::new();
    for (schema, contents) in &ddl.schemas {
        for sequence in contents
            .objects
            .values()
            .filter(|object| object.kind == Kind::Sequence)
        {
            names.insert(qualified(schema, &sequence.name));
        }
        for column in contents.tables.values().flat_map(|table| &table.columns) {
            if let Some(sequence) = &column.identity_sequence {
                names.insert(qualified(schema, &sequence.name));
            }
        }
    }
    names
}

async fn check_supported(
    connection: &mut PgConnection,
    schemas: &[String],
) -> Result<(), DbAdminError> {
    let unknown: bool = sqlx::query_scalar(
        "SELECT EXISTS (
            SELECT FROM pg_type t JOIN pg_namespace n ON n.oid = t.typnamespace WHERE n.nspname::text = ANY($1)
            AND t.typtype = 'p' AND t.typisdefined AND NOT EXISTS (
                SELECT FROM pg_depend d WHERE d.classid = 'pg_type'::regclass
                AND d.objid = t.oid AND d.deptype = 'e'
            )
            UNION ALL
            SELECT FROM pg_proc p JOIN pg_namespace n ON n.oid = p.pronamespace WHERE n.nspname::text = ANY($1)
            AND p.prokind NOT IN ('f', 'p', 'a', 'w')
            AND NOT EXISTS (SELECT FROM pg_depend d WHERE d.classid = 'pg_proc'::regclass
                            AND d.objid = p.oid AND d.deptype = 'e')
         )",
    ).bind(schemas).fetch_one(connection).await?;
    if unknown {
        return Err(DbAdminError::Message(
            "A requested schema contains objects outside the JSON backup format",
        ));
    }
    Ok(())
}
