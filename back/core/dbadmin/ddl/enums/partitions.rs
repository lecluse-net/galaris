use std::collections::{BTreeMap, BTreeSet};

use sqlx::{PgConnection, types::Json};
use uuid::Uuid;

use super::{
    DbAdminError, Ddl, Replacement, array_mapping, ident, literal, qualified, select_schema,
};
use crate::core::dbadmin::{
    ddl::{Kind, Schema, Table, catalog, plan, search_path},
    driver::postgresql::triggers::inspect_clones,
};

type RelationName = (String, String);
type EnumColumns = BTreeMap<String, (String, String, bool)>;

#[derive(sqlx::FromRow)]
struct Node {
    oid: i64,
    depth: i32,
    schema: String,
    name: String,
    parent: Option<i64>,
    supported: bool,
    enum_columns: Option<Json<EnumColumns>>,
}

impl Node {
    fn identity(&self) -> RelationName {
        (self.schema.clone(), self.name.clone())
    }

    fn qualified(&self) -> String {
        qualified(&self.schema, &self.name)
    }

    fn reject(&self, cause: &str) -> DbAdminError {
        DbAdminError::Plan(format!(
            "Cannot replace ENUM used by partition key in {}: {cause}",
            self.qualified()
        ))
    }
}

pub(super) struct PartitionReplacement {
    pub(super) tables: BTreeSet<i64>,
    pub(super) roots: Vec<String>,
    pub(super) validate: String,
    pub(super) stage: Vec<String>,
    pub(super) load: Vec<String>,
    pub(super) restore: Vec<String>,
    pub(super) cleanup: Vec<String>,
    pub(super) projection: BTreeMap<RelationName, Table>,
}

/// Replay the declared partition bounds with the new type. PostgreSQL decides
/// how the mapped rows route and validates the bounds and indexes.
pub(super) async fn prepare(
    connection: &mut PgConnection,
    replacements: &[Replacement<'_>],
    desired: &Ddl,
) -> Result<Option<PartitionReplacement>, DbAdminError> {
    let nodes: Vec<Node> = sqlx::query_as(include_str!("partitions_scope.sql"))
        .bind(
            replacements
                .iter()
                .map(|value| value.schema)
                .collect::<Vec<_>>(),
        )
        .bind(
            replacements
                .iter()
                .map(|value| value.name)
                .collect::<Vec<_>>(),
        )
        .fetch_all(&mut *connection)
        .await?;
    let Some(first) = nodes.first() else {
        return Ok(None);
    };
    if let Some(node) = nodes.iter().find(|node| !node.supported) {
        return Err(
            node.reject("the tree requires direct LIST, HASH or RANGE keys and local tables")
        );
    }
    let tables: BTreeSet<_> = nodes.iter().map(|node| node.oid).collect();
    let table_ids = tables.iter().copied().collect::<Vec<_>>();
    if let Some(reason) = sqlx::query_scalar::<_, String>(include_str!("partitions_blockers.sql"))
        .bind(&table_ids)
        .fetch_optional(&mut *connection)
        .await?
    {
        return Err(first.reject(&reason));
    }

    let mut schemas = BTreeMap::new();
    for node in &nodes {
        if !schemas.contains_key(&node.schema) {
            search_path(connection, &node.schema).await?;
            schemas.insert(
                node.schema.clone(),
                catalog::inspect_schema(connection, &node.schema).await?,
            );
        }
    }
    let mut replay = Ddl::default();
    let mut depths = BTreeMap::new();
    let mut projection = BTreeMap::new();
    let mut sequence_names = BTreeSet::new();
    let mut roots = Vec::new();
    for node in &nodes {
        let contents = &schemas[&node.schema];
        let before = contents
            .tables
            .get(&node.name)
            .ok_or_else(|| node.reject("the current table is absent from the catalogue"))?;
        let mut after = desired
            .schemas
            .get(&node.schema)
            .and_then(|schema| schema.tables.get(&node.name))
            .ok_or_else(|| {
                node.reject("declare every table and bound of the partition tree in the target DDL")
            })?
            .clone();
        if after.access_method.is_none() {
            after.access_method.clone_from(&before.access_method);
        }
        if after.tablespace.is_none() {
            after.tablespace.clone_from(&before.tablespace);
        }
        if after.storage_options.is_none() {
            after.storage_options.clone_from(&before.storage_options);
        }
        if after.partition_index_tablespaces.is_empty() {
            after
                .partition_index_tablespaces
                .clone_from(&before.partition_index_tablespaces);
        }
        if !same_layout(before, &after) {
            return Err(node.reject(
                "rebuild the existing tree with explicit bounds and compatible columns; other table changes need a separate plan",
            ));
        }
        for (column, previous) in after.columns.iter_mut().zip(&before.columns) {
            column.options = column.options.for_rebuild(&previous.options);
        }
        projection.insert(node.identity(), after.clone());
        depths.insert(node.identity(), node.depth);
        if node.parent.is_none() {
            roots.push(node.qualified());
        }
        let schema = replay.schemas.entry(node.schema.clone()).or_default();
        schema.tables.insert(node.name.clone(), after);
        let mut owned_sequences = BTreeSet::new();
        for (key, object) in &contents.objects {
            if object.owning_table() != Some(node.name.as_str())
                || object.kind == Kind::RefConstraint
            {
                continue;
            }
            if object.kind == Kind::Sequence {
                owned_sequences.insert(object.name.clone());
            }
            schema.objects.insert(key.clone(), object.clone());
            if let Some(index) = contents.incomplete_partition_indexes.get(&object.name)
                && index.object_kind() == object.kind
            {
                schema.incomplete_partition_indexes.insert(object.name.clone(), index.clone());
            }
        }
        owned_sequences.extend(
            before
                .columns
                .iter()
                .filter_map(|column| column.identity_sequence.as_ref())
                .map(|sequence| sequence.name.clone()),
        );
        for name in std::iter::once(&node.name).chain(owned_sequences.iter()) {
            let access = contents
                .relation_access
                .get(name)
                .ok_or_else(|| node.reject("cannot capture relation privileges"))?;
            schema.relation_access.insert(name.clone(), access.clone());
        }
        sequence_names.extend(
            owned_sequences
                .into_iter()
                .map(|name| (node.schema.clone(), name)),
        );
    }

    let by_oid: BTreeMap<_, _> = nodes.iter().map(|node| (node.oid, node)).collect();
    for node in &nodes {
        let Some(parent) = node.parent else { continue };
        let parent = &projection[&by_oid[&parent].identity()];
        let child = &projection[&node.identity()];
        if child
            .columns
            .iter()
            .map(|column| &column.name)
            .ne(parent.columns.iter().map(|column| &column.name))
        {
            return Err(node.reject("the physical column order differs from its parent"));
        }
    }
    let namespaces = schemas.keys().cloned().collect::<Vec<_>>();
    for metadata in inspect_clones(connection, &namespaces).await? {
        let root = (metadata.root.schema.clone(), metadata.root.table.clone());
        let child = (
            metadata.trigger.schema.clone(),
            metadata.trigger.table.clone(),
        );
        if depths.contains_key(&root) && depths.contains_key(&child) {
            replay.partition_trigger_clones.push(metadata);
        }
    }

    let staged_schemas: BTreeMap<_, _> = schemas
        .keys()
        .map(|schema| {
            (
                schema.clone(),
                format!("dbadmin_partition_{}", Uuid::new_v4().simple()),
            )
        })
        .collect();
    let (stage, cleanup) = staging(&nodes, &staged_schemas);
    let validate = metadata_guard(connection, &table_ids).await?;

    // Load with no user triggers, rules or row policies on the new tables.
    // Reuse the ordinary DDL planner for owned sequences, table definitions and
    // post-load metadata. Depth orders CREATE TABLE across schema boundaries.
    let empty = Ddl {
        schemas: replay
            .schemas
            .keys()
            .map(|schema| (schema.clone(), Schema::default()))
            .collect(),
        ..Ddl::default()
    };
    let mut expansion = replay.clone();
    expansion.partition_trigger_clones.clear();
    for schema in expansion.schemas.values_mut() {
        schema.relation_access.clear();
        schema.incomplete_partition_indexes.clear();
        schema
            .objects
            .retain(|_, object| object.kind == Kind::Sequence);
        for table in schema.tables.values_mut() {
            table.row_security = Default::default();
            table.replica_identity = None;
            table.partition_index_tablespaces.clear();
        }
    }
    let mut load = ddl_statements(plan::compare(&empty, &expansion, false), &depths)?;
    load.extend(partition_defaults(&nodes, &projection));
    for root in nodes.iter().filter(|node| node.parent.is_none()) {
        let original = &schemas[&root.schema].tables[&root.name];
        load.push(copy_root(
            root,
            original,
            &staged_schemas[&root.schema],
            replacements,
        ));
    }
    for (schema, name) in sequence_names {
        load.push(format!(
            "SELECT pg_catalog.setval({}::regclass, last_value, is_called) FROM {}",
            literal(&qualified(&schema, &name)),
            qualified(&staged_schemas[&schema], &name)
        ));
    }
    let mut restore = ddl_statements(plan::compare(&expansion, &replay, false), &depths)?;
    restore.extend(replay_guard(connection, &nodes, &table_ids).await?);
    Ok(Some(PartitionReplacement {
        tables,
        roots,
        validate,
        stage,
        load,
        restore,
        cleanup,
        projection,
    }))
}

fn same_layout(before: &Table, after: &Table) -> bool {
    let Some(old) = &before.partition else {
        return false;
    };
    let Some(new) = &after.partition else {
        return false;
    };
    if old.key != new.key
        || old.parent != new.parent
        || old.bound.is_some() != new.bound.is_some()
    {
        return false;
    }
    let mut compatible = after.clone();
    compatible.partition = before.partition.clone();
    compatible.storage_options.clone_from(&before.storage_options);
    for (column, original) in compatible.columns.iter_mut().zip(&before.columns) {
        column.default.clone_from(&original.default);
        column.options.clone_from(&original.options);
    }
    &compatible == before
}

fn ddl_statements(
    plan: plan::Plan,
    depths: &BTreeMap<RelationName, i32>,
) -> Result<Vec<String>, DbAdminError> {
    let mut statements = Vec::new();
    let mut previous = String::new();
    for (schema, sql) in plan.partition_replay(depths)? {
        if previous != schema {
            statements.push(select_schema(&schema));
            previous = schema;
        }
        statements.push(sql);
    }
    Ok(statements)
}

fn staging(nodes: &[Node], schemas: &BTreeMap<String, String>) -> (Vec<String>, Vec<String>) {
    let mut stage = schemas
        .values()
        .map(|name| format!("CREATE SCHEMA {}", ident(name)))
        .collect::<Vec<_>>();
    let mut cleanup = Vec::new();
    for node in nodes {
        let namespace = &schemas[&node.schema];
        stage.push(format!(
            "ALTER TABLE {} SET SCHEMA {}",
            node.qualified(),
            ident(namespace)
        ));
        if node.parent.is_none() {
            cleanup.push(format!(
                "DROP TABLE {} RESTRICT",
                qualified(namespace, &node.name)
            ));
        }
    }
    cleanup.extend(
        schemas
            .values()
            .map(|name| format!("DROP SCHEMA {} RESTRICT", ident(name))),
    );
    (stage, cleanup)
}

fn partition_defaults(nodes: &[Node], definitions: &BTreeMap<RelationName, Table>) -> Vec<String> {
    let by_id: BTreeMap<_, _> = nodes.iter().map(|node| (node.oid, node)).collect();
    let mut statements = Vec::new();
    for node in nodes {
        let Some(parent) = node.parent else { continue };
        let root = &definitions[&by_id[&parent].identity()];
        for (child, inherited) in definitions[&node.identity()]
            .columns
            .iter()
            .zip(&root.columns)
        {
            // Same-schema local overrides are already present in the ordinary
            // plan. This also covers a child created in another schema.
            if node.schema == by_id[&parent].schema {
                continue;
            }
            if !child.generated && child.default != inherited.default {
                let clause = child.default.as_ref().map_or_else(
                    || "DROP DEFAULT".into(),
                    |value| format!("SET DEFAULT {value}"),
                );
                statements.push(select_schema(&node.schema));
                statements.push(format!(
                    "ALTER TABLE ONLY {} ALTER COLUMN {} {clause}",
                    node.qualified(),
                    ident(&child.name)
                ));
            }
            if child.nullable != inherited.nullable {
                let action = if child.nullable { "DROP" } else { "SET" };
                statements.push(select_schema(&node.schema));
                statements.push(format!(
                    "ALTER TABLE ONLY {} ALTER COLUMN {} {action} NOT NULL",
                    node.qualified(),
                    ident(&child.name)
                ));
            }
        }
    }
    statements
}

fn copy_root(
    node: &Node,
    table: &Table,
    staging: &str,
    replacements: &[Replacement<'_>],
) -> String {
    let mut names = Vec::new();
    let mut expressions = Vec::new();
    for column in table.columns.iter().filter(|column| !column.generated) {
        let field = ident(&column.name);
        names.push(field.clone());
        let replacement = node
            .enum_columns
            .as_ref()
            .and_then(|columns| columns.0.get(&column.name))
            .and_then(|(schema, name, array)| {
                replacements
                    .iter()
                    .find(|ty| ty.schema == schema && ty.name == name)
                    .map(|ty| (ty, *array))
            });
        expressions.push(match replacement {
            Some((ty, true)) => {
                let mapped = array_mapping(&format!("{field}::text[]"), &ty.array_labels());
                format!("({mapped})::{}[]", qualified(ty.schema, ty.name))
            }
            Some((ty, false)) => {
                let arms = ty
                    .mapping
                    .iter()
                    .filter(|(old, new)| old != new)
                    .map(|(old, new)| format!("WHEN {} THEN {}", literal(old), literal(new)))
                    .collect::<Vec<_>>();
                let expression = if arms.is_empty() {
                    format!("{field}::text")
                } else {
                    format!(
                        "CASE {field}::text {} ELSE {field}::text END",
                        arms.join(" ")
                    )
                };
                format!("({expression})::{}", qualified(ty.schema, ty.name))
            }
            None => field,
        });
    }
    let source = qualified(staging, &node.name);
    format!(
        "DO {}",
        literal(&format!(
            "DECLARE original_row_security text := current_setting('row_security');
                 inserted bigint;
         BEGIN
           PERFORM set_config('row_security', 'off', true);
           INSERT INTO {} ({}) OVERRIDING SYSTEM VALUE SELECT {} FROM {source};
           GET DIAGNOSTICS inserted = ROW_COUNT;
           IF inserted <> (SELECT count(*) FROM {source}) THEN
               RAISE EXCEPTION 'ENUM partition rebuild row count mismatch';
           END IF;
           PERFORM set_config('row_security', original_row_security, true);
         END",
            node.qualified(),
            names.join(", "),
            expressions.join(", "),
        ))
    )
}

async fn metadata_guard(
    connection: &mut PgConnection,
    table_ids: &[i64],
) -> Result<String, DbAdminError> {
    let ids = table_ids
        .iter()
        .map(i64::to_string)
        .collect::<Vec<_>>()
        .join(", ");
    let ids = format!("ARRAY[{ids}]::bigint[]");
    let fingerprint = include_str!("partitions_fingerprint.sql").replace("{relations}", &ids);
    let blockers = include_str!("partitions_blockers.sql").replace("$1::bigint[]", &ids);
    let expected: String = sqlx::query_scalar(sqlx::AssertSqlSafe(fingerprint.as_str()))
        .fetch_one(connection)
        .await?;
    Ok(format!(
        "DO {}",
        literal(&format!(
            "BEGIN IF EXISTS ({blockers}) OR ({fingerprint}) IS DISTINCT FROM {} THEN
           RAISE EXCEPTION 'ENUM partition metadata changed since inspection';
         END IF; END",
            literal(&expected),
        ))
    ))
}

async fn replay_guard(
    connection: &mut PgConnection,
    nodes: &[Node],
    table_ids: &[i64],
) -> Result<Vec<String>, DbAdminError> {
    search_path(connection, "pg_catalog").await?;
    let template = include_str!("partitions_shape.sql");
    let ids = table_ids
        .iter()
        .map(i64::to_string)
        .collect::<Vec<_>>()
        .join(", ");
    let original = template.replace("{relations}", &format!("ARRAY[{ids}]::bigint[]"));
    let expected: String = sqlx::query_scalar(sqlx::AssertSqlSafe(original.as_str())).fetch_one(connection).await?;
    let names = nodes
        .iter()
        .map(|node| format!("{}::regclass::oid::bigint", literal(&node.qualified())))
        .collect::<Vec<_>>()
        .join(", ");
    let rebuilt = template.replace("{relations}", &format!("ARRAY[{names}]::bigint[]"));
    Ok(vec![
        select_schema("pg_catalog"),
        format!(
            "DO {}",
            literal(&format!(
                "BEGIN IF ({rebuilt}) IS DISTINCT FROM {} THEN
           RAISE EXCEPTION 'Cannot preserve all attached ENUM partition objects';
         END IF; END",
                literal(&expected),
            ))
        ),
    ])
}
