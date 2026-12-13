use std::collections::BTreeMap;

use sqlx::{Connection, PgConnection};

use super::{
    Column, ColumnPositions, Ddl, Filters, IdentitySequence, Kind, Object, Partition,
    ReplicaIdentity, RowSecurity, Schema, Table, check_definition, search_path,
};
use crate::core::dbadmin::{
    DbAdminError,
    driver::postgresql::{catalog as postgres, storage_options, tablespace, triggers, user_schemas, view_metadata},
};

pub async fn export(
    connection: &mut PgConnection,
    requested: &[String],
    filters: Filters,
    positions: Option<&ColumnPositions>,
) -> Result<Ddl, DbAdminError> {
    let mut snapshot = connection.begin().await?;
    sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ READ ONLY")
        .execute(&mut *snapshot)
        .await?;
    let include_detached = requested.is_empty();
    let schemas = if include_detached {
        user_schemas(&mut snapshot).await?
    } else {
        requested.to_vec()
    };
    let mut ddl = inspect(&mut snapshot, &schemas).await?;
    if schemas.iter().any(|name| !ddl.schemas.contains_key(name)) {
        return Err(DbAdminError::Message("One or more requested PostgreSQL schemas do not exist"));
    }
    ddl.filter_export(filters, include_detached);
    if let Some(positions) = positions {
        ddl.apply_column_positions(positions);
    }
    snapshot.commit().await?;
    Ok(ddl)
}

pub async fn inspect(
    connection: &mut PgConnection,
    schemas: &[String],
) -> Result<Ddl, DbAdminError> {
    let mut transaction = connection.begin().await?;
    let mut ddl = Ddl::default();
    ddl.foreign_data = super::foreign::inspect(&mut transaction).await?;
    search_path(&mut transaction, "pg_catalog").await?;
    ddl.casts = super::cast::inspect(&mut transaction).await?;
    ddl.transforms = super::transform::inspect(&mut transaction).await?;
    ddl.access_methods = super::access_method::inspect(&mut transaction).await?;
    ddl.publications = super::publication::inspect(&mut transaction).await?;
    ddl.subscriptions = super::subscription::inspect(&mut transaction).await?;
    ddl.event_triggers = super::event_trigger::inspect(&mut transaction).await?;
    ddl.languages = super::language::inspect(&mut transaction).await?;
    ddl.default_privileges = Some(super::default_access::inspect(&mut transaction, None).await?);
    for schema in schemas {
        if postgres::schema_exists(&mut transaction, schema).await? {
            search_path(&mut transaction, schema).await?;
            ddl.schemas.insert(
                schema.clone(),
                inspect_schema(&mut transaction, schema).await?,
            );
            super::transform::inspect_routine_order(&mut transaction, schema, &mut ddl.transforms).await?;
        }
    }
    ddl.partition_trigger_clones = triggers::inspect_clones(&mut transaction, schemas).await?;
    super::trigger_clones::retain(&mut ddl, &Filters::default());
    transaction.commit().await?;
    Ok(ddl)
}

pub(in crate::core::dbadmin) async fn inspect_schema(
    connection: &mut PgConnection,
    schema: &str,
) -> Result<Schema, DbAdminError> {
    let relations = postgres::relations(connection, schema).await?;
    let mut storage_options = storage_options::inspect(connection, schema).await?;
    let mut tablespaces = tablespace::inspect(connection, schema).await?;
    let mut partition_indexes = tablespace::partition_indexes(connection, schema).await?;
    let mut foreign_tables = super::foreign::tables(connection, schema).await?;
    let mut tables = BTreeMap::new();
    for relation in relations {
        let parent = relation.parent_schema.zip(relation.parent_table);
        let partition =
            (relation.partition_key.is_some() || parent.is_some()).then_some(Partition {
                key: relation.partition_key,
                parent,
                bound: relation.partition_bound,
            });
        let foreign = foreign_tables.remove(&relation.name);
        let storage_options = storage_options.remove(&relation.name);
        let tablespace = tablespaces.remove(&relation.name);
        let partition_index_tablespaces = partition_indexes.remove(&relation.name).unwrap_or_default();
        let access_method = relation
            .access_method
            .map(super::access_method::Selection::Name)
            .or_else(|| {
                partition
                    .as_ref()
                    .is_some_and(|layout| layout.key.is_some())
                    .then_some(super::access_method::Selection::Default)
            });
        tables.insert(
            relation.name,
            Table {
                persistence: relation.persistence,
                comment: relation.comment,
                access_method,
                storage_options,
                tablespace,
                partition_index_tablespaces,
                columns: Vec::new(),
                partition,
                inherits: relation.inherits.0,
                row_security: RowSecurity {
                    enabled: relation.row_security_enabled,
                    forced: relation.row_security_forced,
                    ..RowSecurity::default()
                },
                replica_identity: match relation.replica_identity.as_str() {
                    "d" => None,
                    "n" => Some(ReplicaIdentity::Nothing),
                    "f" => Some(ReplicaIdentity::Full),
                    "i" => Some(
                        relation
                            .replica_index
                            .map_or(ReplicaIdentity::Nothing, ReplicaIdentity::Index),
                    ),
                    _ => return Err(DbAdminError::Message("Unknown PostgreSQL replica identity")),
                },
                foreign,
            },
        );
    }

    let attributes = postgres::attributes(connection, schema).await?;
    for a in attributes {
        if let Some(table) = tables.get_mut(&a.table_name) {
            let identity_sequence: Option<IdentitySequence> = a
                .identity_sequence
                .as_deref()
                .map(serde_json::from_str)
                .transpose()
                .map_err(|_| DbAdminError::Message("Invalid identity sequence metadata"))?;
            table.columns.push(Column {
                name: a.name,
                data_type: a.data_type,
                nullable: a.nullable,
                default: a.default,
                default_after_objects: false,
                identity: a.identity,
                identity_sequence,
                generated: a.generated,
                collation: a.collation,
                comment: a.comment,
                options: super::ColumnOptions::from_catalogue(
                    &a.storage,
                    &a.type_storage,
                    &a.compression,
                    a.statistics_target,
                    a.planner_options.0,
                )?,
                inheritance: if table.inherits.is_empty() {
                    super::inheritance::ColumnOrigin::default()
                } else {
                    super::inheritance::ColumnOrigin {
                        parents: a.inherited_from,
                        local: a.local,
                    }
                },
            });
        }
    }

    let mut rows = postgres::objects(connection, schema).await?;
    let mut incomplete_partition_indexes = BTreeMap::new();
    for row in postgres::incomplete_partition_indexes(connection, schema).await? {
        let backing_constraint = match row.backing_constraint.as_deref() {
            None => None,
            Some("p") => Some(Kind::PrimaryConstraint),
            Some("u") => Some(Kind::UniqueConstraint),
            Some("x") => Some(Kind::ExclusionConstraint),
            _ => return Err(DbAdminError::Message("Unknown partition index backing constraint")),
        };
        incomplete_partition_indexes.insert(
            row.name.clone(),
            super::partition_index::Node {
                partitioned: row.partitioned,
                valid: row.valid,
                backing_constraint,
                parent: row.parent_schema.zip(row.parent_name).map(|(schema, name)| {
                    super::partition_index::Parent { schema, name }
                }),
            },
        );
        if backing_constraint.is_some() {
            // PostgreSQL creates the physical index as part of ADD CONSTRAINT.
            continue;
        }
        rows.push(postgres::CatalogObject {
            name: row.name,
            kind: "i".into(),
            parent: Some(row.table_name),
            identity_arguments: None,
            definition: row.definition,
            owner_table: None,
            owner_column: None,
            trigger_mode: None,
        });
    }
    let unpopulated = postgres::unpopulated_materialized_views(connection, schema).await?;
    let mut routines = super::routine::inspect(connection, schema).await?;
    let mut type_access = super::type_access::inspect(connection, schema).await?;
    let mut range_dependencies = super::base_type::inspect_range_dependencies(connection, schema).await?;
    let access_methods = super::access_method::relation_objects(connection, schema).await?;
    let mut views = view_metadata::inspect(connection, schema).await?;
    let mut policy_comments = postgres::policy_comments(connection, schema).await?;
    let mut trigger_comments = triggers::root_comments(connection, schema).await?;
    let mut objects = BTreeMap::new();
    for row in rows {
        let kind = match row.kind.as_str() {
            "E" => Kind::Extension,
            "D" => Kind::Domain,
            "C" => Kind::CompositeType,
            "R" => Kind::RangeType,
            "L" => Kind::Policy,
            "W" => Kind::Rule,
            "S" => Kind::Sequence,
            "p" => Kind::PrimaryConstraint,
            "u" => Kind::UniqueConstraint,
            "c" => Kind::CheckConstraint,
            "x" => Kind::ExclusionConstraint,
            "F" => Kind::Function,
            "P" => Kind::Procedure,
            "v" => Kind::View,
            "m" => Kind::MaterializedView,
            "f" => Kind::RefConstraint,
            "i" => Kind::Index,
            "t" => Kind::Trigger,
            _ => return Err(DbAdminError::Message("Unknown PostgreSQL catalogue object")),
        };
        let (routine_access, routine_language) = row
            .identity_arguments
            .as_ref()
            .and_then(|arguments| routines.remove(&(row.name.clone(), arguments.clone())))
            .map_or((None, None), |routine| (Some(routine.access), routine.language));
        let comment = row.parent.as_ref().and_then(|table| match kind {
            Kind::Policy => policy_comments.remove(&(table.clone(), row.name.clone())),
            Kind::Trigger => trigger_comments.remove(&(table.clone(), row.name.clone())),
            _ => None,
        });
        let object = Object {
            kind,
            range_dependencies: (kind == Kind::RangeType)
                .then(|| range_dependencies.remove(&row.name))
                .flatten(),
            type_access: matches!(kind, Kind::Domain | Kind::CompositeType | Kind::RangeType)
                .then(|| type_access.remove(&row.name))
                .flatten(),
            text_search: None,
            base_type: None,
            routine_access,
            routine_language,
            materialized_unpopulated: kind == Kind::MaterializedView
                && unpopulated.contains(&row.name),
            access_method: if matches!(
                kind,
                Kind::MaterializedView | Kind::Index | Kind::ExclusionConstraint
            ) {
                access_methods.get(&row.name).cloned()
            } else {
                None
            },
            storage_options: if kind == Kind::MaterializedView {
                storage_options.remove(&row.name)
            } else {
                None
            },
            view_metadata: if kind == Kind::View { views.remove(&row.name) } else { None },
            tablespace: if kind.has_tablespace() {
                tablespaces.remove(&row.name)
            } else {
                None
            },
            name: row.name,
            parent: row.parent,
            identity_arguments: row.identity_arguments,
            definition: if kind == Kind::CheckConstraint {
                check_definition(&row.definition).into_owned()
            } else {
                row.definition
            },
            sequence_owner: row.owner_table.zip(row.owner_column),
            trigger_mode: row.trigger_mode,
            owner: None,
            comment,
            statistics_target: None,
            parent_schema: None,
            aggregate_access: None,
        };
        objects.insert(object.key(), object);
    }
    for (name, value) in postgres::base_types(connection, schema).await? {
        let definition = serde_json::from_value(value).map_err(|error| {
            DbAdminError::Plan(format!("Invalid PostgreSQL base type metadata for {schema}.{name}: {error}"))
        })?;
        let object = Object {
            kind: Kind::BaseType,
            type_access: type_access.remove(&name),
            name,
            parent: None,
            identity_arguments: None,
            definition: String::new(),
            sequence_owner: None,
            trigger_mode: None,
            materialized_unpopulated: false,
            access_method: None,
            storage_options: None,
            view_metadata: None,
            tablespace: None,
            owner: None,
            comment: None,
            statistics_target: None,
            parent_schema: None,
            aggregate_access: None,
            routine_access: None,
            routine_language: None,
            base_type: Some(definition),
            range_dependencies: None,
            text_search: None,
        };
        objects.insert(object.key(), object);
    }
    for (name, owner, comment) in postgres::shell_types(connection, schema).await? {
        let object = Object {
            kind: Kind::ShellType,
            name,
            parent: None,
            identity_arguments: None,
            definition: String::new(),
            sequence_owner: None,
            trigger_mode: None,
            materialized_unpopulated: false,
            access_method: None,
            storage_options: None,
            view_metadata: None,
            tablespace: None,
            owner: Some(owner),
            comment,
            statistics_target: None,
            parent_schema: None,
            aggregate_access: None,
            routine_access: None,
            routine_language: None,
            type_access: None,
            base_type: None,
            range_dependencies: None,
            text_search: None,
        };
        objects.insert(object.key(), object);
    }
    for object in super::extra_objects::inspect(connection, schema).await? {
        objects.insert(object.key(), object);
    }
    for object in super::aggregate::inspect(connection, schema).await? {
        objects.insert(object.key(), object);
    }
    for object in super::text_search::inspect(connection, schema).await? {
        objects.insert(object.key(), object);
    }
    for object in super::conversion::inspect(connection, schema).await? {
        objects.insert(object.key(), object);
    }
    let relation_access = super::relation_access::inspect(
        connection,
        schema,
        &super::relation_access::declared(&tables, &objects),
    )
    .await?;
    let (operator_families, operator_classes, operator_class_uses) =
        super::operator_class::inspect(connection, schema).await?;
    Ok(Schema {
        tables,
        objects,
        incomplete_partition_indexes,
        operators: super::operator::inspect(connection, schema).await?,
        operator_families,
        operator_classes,
        operator_class_uses,
        enums: super::enums::inspect(connection, schema).await?,
        access: super::namespace::inspect(connection, schema).await?,
        default_privileges: Some(super::default_access::inspect(connection, Some(schema)).await?),
        relation_access,
    })
}
