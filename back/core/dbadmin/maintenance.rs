use std::collections::{BTreeMap, BTreeSet};

use sqlx::{Connection, PgConnection};

use super::{
    DbAdminError, LOCK_KEY,
    ddl::Filters,
    driver::postgresql::{
        SequenceBinding, ident, materialized_views, qualified, sequence_bindings, valid_schema,
    },
};

fn check_schemas(schemas: &[String]) -> Result<(), DbAdminError> {
    if schemas.is_empty() || schemas.iter().any(|name| !valid_schema(name)) {
        return Err(DbAdminError::Message("Specify one or more user schemas"));
    }
    Ok(())
}

pub async fn repair_sequences(
    connection: &mut PgConnection,
    schemas: &[String],
    filters: &Filters,
) -> Result<Vec<String>, DbAdminError> {
    check_schemas(schemas)?;
    let mut transaction = connection.begin().await?;
    sqlx::query("SELECT pg_advisory_xact_lock($1)")
        .bind(LOCK_KEY)
        .execute(&mut *transaction)
        .await?;
    let mut bindings = sequence_bindings(&mut transaction, schemas, &[], &[]).await?;
    bindings.retain(|binding| {
        filters.matches_sequence_binding(
            (&binding.table_schema, &binding.table_name),
            (&binding.schema, &binding.name),
        )
    });
    let repaired = repair_linked_sequences(&mut transaction, bindings, |_| Ok(())).await?;
    transaction.commit().await?;
    Ok(repaired)
}

pub(super) async fn repair_transformed_sequences(
    connection: &mut PgConnection,
    sequences: &[String],
    tables: &[String],
) -> Result<(), DbAdminError> {
    let bindings = sequence_bindings(connection, &[], sequences, tables).await?;
    repair_linked_sequences(connection, bindings, |_| Ok(())).await?;
    Ok(())
}

pub(super) async fn repair_declared_sequences(
    connection: &mut PgConnection,
    tables: &BTreeSet<(&str, &str)>,
    filters: &Filters,
    before_restart: impl FnMut(&SequenceBinding) -> Result<(), DbAdminError>,
) -> Result<Vec<String>, DbAdminError> {
    if tables.is_empty() {
        return Ok(Vec::new());
    }
    let schemas = tables
        .iter()
        .map(|(schema, _)| (*schema).to_owned())
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect::<Vec<_>>();
    let mut bindings = sequence_bindings(connection, &schemas, &[], &[]).await?;
    bindings.retain(|binding| {
        let table = (binding.table_schema.as_str(), binding.table_name.as_str());
        tables.contains(&table)
            && filters.matches_sequence_binding(table, (&binding.schema, &binding.name))
    });
    repair_linked_sequences(connection, bindings, before_restart).await
}

async fn repair_linked_sequences(
    connection: &mut PgConnection,
    bindings: Vec<SequenceBinding>,
    mut before_restart: impl FnMut(&SequenceBinding) -> Result<(), DbAdminError>,
) -> Result<Vec<String>, DbAdminError> {
    let mut repaired = Vec::new();
    for sequence in bindings {
        let table = qualified(&sequence.table_schema, &sequence.table_name);
        let seq = qualified(&sequence.schema, &sequence.name);
        // Keep ordinary writes out while comparing the table and sequence. Recheck
        // after taking the sequence's own DDL lock to cover direct nextval calls.
        sqlx::query(sqlx::AssertSqlSafe(format!("LOCK TABLE {table} IN SHARE ROW EXCLUSIVE MODE")))
            .execute(&mut *connection)
            .await?;
        let aggregate = if sequence.increment > 0 { "max" } else { "min" };
        let column = ident(&sequence.column);
        let boundary: Option<i64> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            "SELECT {aggregate}({column})::bigint FROM {table}"
        )))
        .fetch_one(&mut *connection)
        .await?;
        let Some(boundary) = boundary else { continue };
        let state = format!("SELECT last_value, is_called FROM {seq}");
        let (last, called) = sqlx::query_as(sqlx::AssertSqlSafe(state.as_str())).fetch_one(&mut *connection).await?;
        if next_after_rows(&sequence, boundary, last, called)?.is_some() {
            sqlx::query(sqlx::AssertSqlSafe(format!(
                "ALTER SEQUENCE {seq} INCREMENT BY {}",
                sequence.increment
            )))
            .execute(&mut *connection)
            .await?;
            let (last, called) = sqlx::query_as(sqlx::AssertSqlSafe(state.as_str())).fetch_one(&mut *connection).await?;
            if let Some(next) = next_after_rows(&sequence, boundary, last, called)? {
                before_restart(&sequence)?;
                sqlx::query(sqlx::AssertSqlSafe(format!("ALTER SEQUENCE {seq} RESTART WITH {next}")))
                    .execute(&mut *connection)
                    .await?;
                repaired.push(seq);
            }
        }
    }
    Ok(repaired)
}

fn next_after_rows(
    sequence: &SequenceBinding,
    boundary: i64,
    last: i64,
    called: bool,
) -> Result<Option<i64>, DbAdminError> {
    let increment = i128::from(sequence.increment);
    let next = i128::from(last) + if called { increment } else { 0 };
    let boundary = i128::from(boundary);
    if increment > 0 && next > boundary || increment < 0 && next < boundary {
        return Ok(None);
    }
    let next = next + ((boundary - next) / increment + 1) * increment;
    if next < i128::from(sequence.minimum) || next > i128::from(sequence.maximum) {
        return Err(DbAdminError::Message(
            "Sequence repair would exceed its declared bounds",
        ));
    }
    Ok(Some(next as i64))
}

pub async fn refresh_views(
    connection: &mut PgConnection,
    schemas: &[String],
    filters: &Filters,
) -> Result<Vec<String>, DbAdminError> {
    check_schemas(schemas)?;
    let mut transaction = connection.begin().await?;
    sqlx::query("SELECT pg_advisory_xact_lock($1)")
        .bind(LOCK_KEY)
        .execute(&mut *transaction)
        .await?;
    let mut views = materialized_views::list(&mut transaction, schemas).await?;
    views.retain(|view| filters.matches_materialized_view(&view.schema, &view.name));
    let names = refresh_selected_views(&mut transaction, &views, false).await?;
    transaction.commit().await?;
    Ok(names)
}

pub(super) async fn refresh_selected_views(
    connection: &mut PgConnection,
    views: &[materialized_views::MaterializedView],
    from_archive: bool,
) -> Result<Vec<String>, DbAdminError> {
    use materialized_views::Refresh;

    if views.is_empty() {
        return Ok(Vec::new());
    }
    let identities: Vec<_> = views.iter().map(|view| view.oid).collect();
    let dependencies = materialized_views::dependencies(connection, &identities).await?;
    let mut by_view = BTreeMap::<i64, BTreeSet<i64>>::new();
    for (view, dependency) in dependencies {
        by_view.entry(view).or_default().insert(dependency);
    }
    let mut refreshed = BTreeSet::new();
    let mut names = Vec::new();
    while refreshed.len() < views.len() {
        let previous_count = refreshed.len();
        let mut deferred = None;
        for view in views {
            if refreshed.contains(&view.oid)
                || by_view.get(&view.oid).is_some_and(|deps| !deps.is_subset(&refreshed))
            {
                continue;
            }
            let outcome = if from_archive {
                view.restore_data(connection).await?
            } else {
                Refresh::Complete(view.refresh(connection).await?)
            };
            match outcome {
                Refresh::Complete(name) => {
                    names.push(name);
                    refreshed.insert(view.oid);
                }
                Refresh::AwaitingData(error) => {
                    deferred.get_or_insert(error);
                }
            }
        }
        if previous_count == refreshed.len() {
            return Err(deferred.unwrap_or(DbAdminError::Message(
                "Materialized views have a dependency cycle",
            )));
        }
    }
    Ok(names)
}
