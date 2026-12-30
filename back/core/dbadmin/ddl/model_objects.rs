use sqlx::{Connection, PgConnection};

use super::{Kind, Schema, ident, missing_object, routine, search_path, sql_tokens::top_level};
use crate::core::dbadmin::{
    DbAdminError,
    model::{MaterializedPopulation, ModuleObject},
};

pub(in crate::core::dbadmin) async fn compile<'a>(
    connection: &mut PgConnection,
    schema: &str,
    objects: impl IntoIterator<Item = &'a ModuleObject>,
) -> Result<(), DbAdminError> {
    let mut pending = objects.into_iter().collect::<Vec<_>>();
    pending.sort_by_key(|object| match object.definition.kind {
        Kind::Collation => 0,
        Kind::Trigger => 2,
        _ => 1,
    });
    while !pending.is_empty() {
        let mut deferred = Vec::new();
        for object in &pending {
            let mut attempt = connection.begin().await?;
            search_path(&mut attempt, schema).await?;
            let statement = object.definition.compilation_statement();
            let outcome = match sqlx::query(sqlx::AssertSqlSafe(statement.as_str())).execute(&mut *attempt).await {
                Ok(_) => finish_compilation(&mut attempt, schema, object)
                    .await
                    .map_err(|error| (false, error)),
                Err(error) => {
                    let retry = error
                        .as_database_error()
                        .and_then(|cause| cause.code())
                        .is_some_and(|code| missing_object(&code));
                    let failure = DbAdminError::Plan(format!(
                        "Could not compile PostgreSQL object {} for module {}: {}",
                        object.definition.identity(),
                        object.module,
                        DbAdminError::from(error)
                    ));
                    Err((retry, failure))
                }
            };
            let Err((retry, failure)) = outcome else {
                attempt.commit().await?;
                continue;
            };
            if let Err(rollback) = attempt.rollback().await {
                return Err(DbAdminError::Plan(format!(
                    "{failure}\nCould not roll back the compilation savepoint: {}",
                    DbAdminError::from(rollback)
                )));
            }
            if !retry {
                return Err(failure);
            }
            deferred.push((*object, failure));
        }
        if deferred.len() == pending.len() {
            return Err(deferred.remove(0).1);
        }
        pending = deferred.into_iter().map(|(object, _)| object).collect();
    }
    Ok(())
}

async fn finish_compilation(
    connection: &mut PgConnection,
    schema: &str,
    object: &ModuleObject,
) -> Result<(), DbAdminError> {
    deparse_path(connection, schema).await?;
    let definition = object.definition;
    let matches: bool = if let Some(arguments) = definition.identity_arguments {
        let kind = if definition.kind == Kind::Function {
            "f"
        } else {
            "p"
        };
        sqlx::query_scalar(
            "SELECT EXISTS(SELECT FROM pg_catalog.pg_proc p
              JOIN pg_catalog.pg_namespace n ON n.oid = p.pronamespace
              WHERE n.nspname = $1 AND p.proname = $2 AND p.prokind::text = $3
                AND pg_catalog.oidvectortypes(p.proargtypes) = $4)",
        )
        .bind(schema)
        .bind(definition.name)
        .bind(kind)
        .bind(arguments)
        .fetch_one(&mut *connection)
        .await?
    } else if matches!(definition.kind, Kind::CompositeType | Kind::Domain) {
        let kind = if definition.kind == Kind::CompositeType {
            "c"
        } else {
            "d"
        };
        sqlx::query_scalar(
            "SELECT EXISTS(SELECT FROM pg_catalog.pg_type t
              JOIN pg_catalog.pg_namespace n ON n.oid = t.typnamespace
              LEFT JOIN pg_catalog.pg_class c ON c.oid = t.typrelid
              WHERE n.nspname = $1 AND t.typname = $2 AND t.typtype::text = $3
                AND t.typisdefined AND ($3 <> 'c' OR c.relkind = 'c'))",
        )
        .bind(schema)
        .bind(definition.name)
        .bind(kind)
        .fetch_one(&mut *connection)
        .await?
    } else if definition.kind == Kind::Collation {
        sqlx::query_scalar(
            "SELECT EXISTS(SELECT FROM pg_catalog.pg_collation c
              JOIN pg_catalog.pg_namespace n ON n.oid = c.collnamespace
              WHERE n.nspname = $1 AND c.collname = $2)",
        )
        .bind(schema)
        .bind(definition.name)
        .fetch_one(&mut *connection)
        .await?
    } else if let Some(table) = definition.trigger_table() {
        sqlx::query_scalar(
            "SELECT EXISTS(SELECT FROM pg_catalog.pg_trigger t
              JOIN pg_catalog.pg_class c ON c.oid = t.tgrelid
              JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace
              WHERE n.nspname = $1 AND c.relname = $2 AND t.tgname = $3
                AND NOT t.tgisinternal AND t.tgparentid = 0)",
        )
        .bind(schema)
        .bind(table)
        .bind(definition.name)
        .fetch_one(&mut *connection)
        .await?
    } else if let Some(table) = definition.policy_table() {
        sqlx::query_scalar(
            "SELECT EXISTS(SELECT FROM pg_catalog.pg_policy p
              JOIN pg_catalog.pg_class c ON c.oid = p.polrelid
              JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace
              WHERE n.nspname = $1 AND c.relname = $2 AND p.polname = $3)",
        )
        .bind(schema)
        .bind(table)
        .bind(definition.name)
        .fetch_one(&mut *connection)
        .await?
    } else {
        let kind = match definition.kind {
            Kind::MaterializedView => "m",
            Kind::Sequence => "S",
            _ => "v",
        };
        sqlx::query_scalar(
            "SELECT EXISTS(SELECT FROM pg_catalog.pg_class c
              JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace
              WHERE n.nspname = $1 AND c.relname = $2 AND c.relkind::text = $3)",
        )
        .bind(schema)
        .bind(definition.name)
        .bind(kind)
        .fetch_one(&mut *connection)
        .await?
    };
    if !matches {
        return Err(missing_definition(object));
    }
    if let Some(statement) = definition.trigger_mode_statement() {
        sqlx::query(sqlx::AssertSqlSafe(statement.as_str()))
            .execute(connection)
            .await
            .map_err(|error| {
                DbAdminError::Plan(format!(
                    "Could not compile mode for PostgreSQL trigger {} in module {}: {}",
                    definition.identity(),
                    object.module,
                    DbAdminError::from(error),
                ))
            })?;
    }
    Ok(())
}

pub(in crate::core::dbadmin) async fn deparse_path(
    connection: &mut PgConnection,
    schema: &str,
) -> Result<(), DbAdminError> {
    // Extension type names deparse as they do in public. Model objects
    // take precedence and their SQL compiles without live public fallbacks.
    sqlx::query("SELECT set_config('search_path', $1, true)")
        .bind(format!("{}, public", ident(schema)))
        .execute(connection)
        .await?;
    Ok(())
}

fn missing_definition(object: &ModuleObject) -> DbAdminError {
    DbAdminError::Plan(format!(
        "Module {} did not compile the declared PostgreSQL object {}",
        object.module,
        object.definition.identity()
    ))
}

pub(in crate::core::dbadmin) fn canonicalize(
    target: &mut Schema,
    schema: &str,
    objects: &[ModuleObject],
) -> Result<(), DbAdminError> {
    let local_schema = format!("{schema}.");
    let local_collation = format!(" COLLATE {local_schema}");
    for table in target.tables.values_mut() {
        for column in &mut table.columns {
            if let Some(collation) = &mut column.collation
                && let Some(name) = collation.strip_prefix(&local_schema)
            {
                *collation = format!("public.{name}");
            }
        }
    }
    for object in objects {
        let key = object.definition.identity();
        let compiled = target
            .objects
            .get_mut(&key)
            .ok_or_else(|| missing_definition(object))?;
        if let Some(population) = object.definition.materialized_population() {
            // Validate query shape without running it in the compilation schema.
            compiled.materialized_unpopulated = population == MaterializedPopulation::Unpopulated;
        }
        if compiled.kind == Kind::Collation {
            compiled.owner = None;
            compiled.comment = None;
        }
        if matches!(compiled.kind, Kind::CompositeType | Kind::Domain) {
            // The type catalogue always qualifies declared attribute
            // collations, even when they are visible on the search path.
            compiled.definition = compiled
                .definition
                .replace(&local_collation, " COLLATE public.");
        }
        if compiled.kind == Kind::Trigger {
            // PostgreSQL always qualifies the table in a trigger's CREATE
            // header. Keep the arguments and WHEN predicates unchanged.
            let qualifier = top_level(&compiled.definition).and_then(|tokens| {
                tokens.windows(3).find_map(|tokens| match tokens {
                    [(_, "ON"), (start, name), (_, ".")] if *name == schema => Some(*start),
                    _ => None,
                })
            });
            let start = qualifier.ok_or_else(|| {
                DbAdminError::Plan(format!(
                    "Module {} compiled an invalid trigger table for {key}",
                    object.module
                ))
            })?;
            compiled
                .definition
                .replace_range(start..start + schema.len(), "public");
        }
        if let Some(keyword) = routine::keyword(compiled.kind) {
            // PostgreSQL always qualifies a deparsed routine's CREATE header.
            // Its body is relative to the compilation schema when deparsed.
            let prefix = format!("CREATE OR REPLACE {keyword} {schema}.");
            let definition = compiled.definition.strip_prefix(&prefix).ok_or_else(|| {
                DbAdminError::Plan(format!(
                    "Module {} compiled an invalid routine header for {key}",
                    object.module
                ))
            })?;
            compiled.definition = format!("CREATE OR REPLACE {keyword} public.{definition}");
        }
        if (schema != "public" && compiled.definition.contains(schema)) || !compiled.valid() {
            return Err(DbAdminError::Plan(format!(
                "Module {} compiled a non-portable definition for {key}",
                object.module
            )));
        }
    }
    Ok(())
}
