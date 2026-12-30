use std::collections::{BTreeMap, BTreeSet};

use sqlx::{Connection, PgConnection};

use super::{
    Action, DbAdminError, Ddl, Kind, LOCK_KEY, Plan, Schema, compare, inspect, qualified,
    valid_schema,
};
use crate::core::dbadmin::{ddl::Filters, driver::postgresql::triggers};

type Relations = BTreeSet<(String, String)>;

pub(in crate::core::dbadmin::ddl) fn supports_kind(kind: Kind) -> bool {
    matches!(
        kind,
        Kind::Aggregate
            | Kind::CheckConstraint
            | Kind::Collation
            | Kind::CompositeType
            | Kind::Conversion
            | Kind::Domain
            | Kind::ExclusionConstraint
            | Kind::ExtendedStatistics
            | Kind::Function
            | Kind::Index
            | Kind::Policy
            | Kind::PrimaryConstraint
            | Kind::Procedure
            | Kind::RefConstraint
            | Kind::Rule
            | Kind::Sequence
            | Kind::ShellType
            | Kind::TextSearchConfiguration
            | Kind::TextSearchDictionary
            | Kind::TextSearchParser
            | Kind::TextSearchTemplate
            | Kind::Trigger
            | Kind::UniqueConstraint
            | Kind::View
    )
}

pub async fn clear_catalogue(
    connection: &mut PgConnection,
    schemas: &[String],
    filters: &Filters,
    drop_schemas: bool,
    apply: bool,
) -> Result<Plan, DbAdminError> {
    filters.validate_clear()?;
    if schemas.is_empty() || schemas.iter().any(|name| !valid_schema(name)) {
        return Err(DbAdminError::Message(
            "DDL clear requires explicit user schema names",
        ));
    }
    if drop_schemas && schemas.iter().any(|name| name == "public") {
        return Err(DbAdminError::Message(
            "DDL clear preserves the public schema",
        ));
    }
    let schemas: Vec<_> = schemas
        .iter()
        .cloned()
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    let mut transaction = connection.begin().await?;
    sqlx::query("SELECT pg_catalog.pg_advisory_xact_lock($1)")
        .bind(LOCK_KEY)
        .execute(&mut *transaction)
        .await?;
    if !apply {
        triggers::protect_simulated_ddl(&mut transaction).await?;
    }
    let result = clear_transaction(&mut transaction, &schemas, filters, drop_schemas).await;
    match (result, apply) {
        (Ok(plan), true) => {
            transaction.commit().await?;
            Ok(plan)
        }
        (Ok(plan), false) => {
            transaction.rollback().await?;
            Ok(plan)
        }
        (Err(error), _) => {
            if let Err(rollback) = transaction.rollback().await {
                return Err(DbAdminError::Plan(format!(
                    "{error}\nCould not roll back DDL clear: {}",
                    DbAdminError::from(rollback)
                )));
            }
            Err(error)
        }
    }
}

async fn clear_transaction(
    connection: &mut PgConnection,
    schemas: &[String],
    filters: &Filters,
    drop_schemas: bool,
) -> Result<Plan, DbAdminError> {
    let catalogue = inspect(connection, schemas).await?;
    let selected = local_selection(&catalogue, filters);
    let selection = Filters::exact_snapshot(&selected);
    let mut affected = relations_removed(&selected);
    affected.extend(selected.schemas.iter().flat_map(|(schema, contents)| {
        contents
            .objects
            .values()
            .filter(|object| object.kind != Kind::ExtendedStatistics)
            .filter_map(|object| {
                object
                    .owning_table()
                    .map(|table| (schema.clone(), table.to_owned()))
            })
    }));

    // Pin relations before re-reading the catalogue so a concurrent DDL
    // cannot attach objects after we have checked the removal boundary.
    validate_relations(connection, &affected).await?;
    for (schema, table) in &affected {
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "LOCK TABLE ONLY {} IN ACCESS EXCLUSIVE MODE",
            qualified(schema, table)
        )))
        .execute(&mut *connection)
        .await?;
    }
    validate_relations(connection, &affected).await?;
    let catalogue = if affected.is_empty() {
        catalogue
    } else {
        inspect(connection, schemas).await?
    };
    let selected = local_selection(&catalogue, &selection);
    let relations = relations_removed(&selected);
    protect_attachments(connection, &catalogue, &selected, &relations).await?;
    let target = if drop_schemas {
        Ddl {
            remove_schemas: selected.schemas.keys().cloned().collect(),
            ..Ddl::default()
        }
    } else {
        Ddl {
            schemas: selected
                .schemas
                .keys()
                .map(|schema| (schema.clone(), Schema::default()))
                .collect(),
            ..Ddl::default()
        }
    };
    let plan = compare(&selected, &target, true);
    if plan
        .steps
        .iter()
        .any(|step| step.event.action != Action::Drop)
    {
        return Err(DbAdminError::Message(
            "DDL clear requires a removal-only plan",
        ));
    }
    plan.apply(connection).await?;
    if !plan.is_empty() {
        let current = inspect(connection, schemas).await?;
        compare(&local_selection(&current, &selection), &target, true).check_model_convergence()?;
    }
    Ok(plan)
}

fn local_selection(catalogue: &Ddl, filters: &Filters) -> Ddl {
    let mut selected = Ddl {
        schemas: catalogue.schemas.clone(),
        ..Ddl::default()
    };
    filters.apply(&mut selected);
    for contents in selected.schemas.values_mut() {
        contents
            .objects
            .retain(|_, object| supports_kind(object.kind));
        contents.operators.clear();
        contents.operator_classes.clear();
        contents.operator_families.clear();
    }
    selected
}

fn relations_removed(selected: &Ddl) -> Relations {
    selected
        .schemas
        .iter()
        .flat_map(|(schema, contents)| {
            contents
                .tables
                .keys()
                .cloned()
                .chain(
                    contents.objects.values().filter_map(|object| {
                        (object.kind == Kind::View).then(|| object.name.clone())
                    }),
                )
                .map(|name| (schema.clone(), name))
        })
        .collect()
}

async fn validate_relations(
    connection: &mut PgConnection,
    relations: &Relations,
) -> Result<(), DbAdminError> {
    if relations.is_empty() {
        return Ok(());
    }
    let (schemas, names): (Vec<_>, Vec<_>) = relations.iter().cloned().unzip();
    let unsupported: Option<(String, String)> = sqlx::query_as(
        "SELECT n.nspname::text, c.relname::text
         FROM unnest($1::text[], $2::text[]) AS target(schema, name)
         JOIN pg_catalog.pg_namespace n ON n.nspname = target.schema
         JOIN pg_catalog.pg_class c ON c.relnamespace = n.oid AND c.relname = target.name
         WHERE c.relkind NOT IN ('r', 'v') OR c.reloftype <> 0 OR EXISTS (
           SELECT FROM pg_catalog.pg_inherits i WHERE c.oid IN (i.inhparent, i.inhrelid)
         )
         ORDER BY 1, 2 LIMIT 1",
    )
    .bind(schemas)
    .bind(names)
    .fetch_optional(connection)
    .await?;
    if let Some((schema, name)) = unsupported {
        return Err(DbAdminError::Plan(format!(
            "DDL clear only handles ordinary relations without inheritance or partitions: {}",
            qualified(&schema, &name)
        )));
    }
    Ok(())
}

async fn protect_attachments(
    connection: &mut PgConnection,
    catalogue: &Ddl,
    selected: &Ddl,
    relations: &Relations,
) -> Result<(), DbAdminError> {
    for (schema, contents) in &catalogue.schemas {
        let selected_objects = selected.schemas.get(schema).map(|scope| &scope.objects);
        for (key, object) in &contents.objects {
            let Some(table) = object.owning_table() else {
                continue;
            };
            let parent_schema = object.parent_schema.as_ref().unwrap_or(schema);
            if relations.contains(&(parent_schema.clone(), table.to_owned()))
                && !selected_objects.is_some_and(|objects| objects.contains_key(key))
            {
                return Err(protected_attachment(
                    parent_schema,
                    table,
                    &qualified(schema, &object.name),
                ));
            }
        }
    }
    let tables: BTreeMap<_, _> = selected
        .schemas
        .iter()
        .flat_map(|(schema, contents)| {
            contents
                .tables
                .iter()
                .map(|(name, table)| ((schema.clone(), name.clone()), table))
        })
        .collect();
    for (name, publication) in &catalogue.publications {
        if let Some(((schema, table), _)) = tables.iter().find(|((schema, name), table)| {
            table.persistence == "p"
                && (publication.all_tables
                    || publication.schemas.contains(schema)
                    || publication
                        .tables
                        .iter()
                        .any(|member| member.schema == *schema && member.table == *name))
        }) {
            return Err(protected_attachment(
                schema,
                table,
                &format!("publication {name}"),
            ));
        }
    }
    if tables.is_empty() {
        return Ok(());
    }
    // Extended statistics can belong to a different namespace than the
    // table they depend on. Look them up by relation OID rather than scope.
    let (schemas, names): (Vec<_>, Vec<_>) = tables.into_keys().unzip();
    let statistics: Vec<(String, String, String, String)> = sqlx::query_as(
        "SELECT target.schema, target.name, stats_schema.nspname::text, s.stxname::text
         FROM unnest($1::text[], $2::text[]) AS target(schema, name)
         JOIN pg_catalog.pg_namespace n ON n.nspname = target.schema
         JOIN pg_catalog.pg_class c ON c.relnamespace = n.oid AND c.relname = target.name
         JOIN pg_catalog.pg_statistic_ext s ON s.stxrelid = c.oid
         JOIN pg_catalog.pg_namespace stats_schema ON stats_schema.oid = s.stxnamespace
         ORDER BY 1, 2, 3, 4",
    )
    .bind(schemas)
    .bind(names)
    .fetch_all(connection)
    .await?;
    for (schema, table, namespace, name) in statistics {
        if !selected.schemas.get(&namespace).is_some_and(|contents| {
            contents
                .objects
                .values()
                .any(|object| object.kind == Kind::ExtendedStatistics && object.name == name)
        }) {
            return Err(protected_attachment(
                &schema,
                &table,
                &qualified(&namespace, &name),
            ));
        }
    }
    Ok(())
}

fn protected_attachment(schema: &str, table: &str, attachment: &str) -> DbAdminError {
    DbAdminError::Plan(format!(
        "DDL clear would remove {attachment} outside the selected scope of {}",
        qualified(schema, table)
    ))
}
