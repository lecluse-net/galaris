use std::{collections::BTreeSet, str::FromStr};

use serde::Serialize;
use sqlx::{Connection, PgConnection};

use super::{Migration, SNAPSHOT_SETTING, validate_hook, validate_snapshot_lengths};
use crate::core::dbadmin::{DbAdminError, LOCK_KEY, ddl, driver::postgresql::triggers};
use ddl::event::{Action, Event, Structural, Subject};

#[derive(Clone, Copy, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum TestPhase {
    Utile,
    Before,
    After,
    AfterDataset,
}

impl TestPhase {
    fn name(self) -> &'static str {
        match self {
            Self::Utile => "utile",
            Self::Before => "before",
            Self::After => "after",
            Self::AfterDataset => "after-dataset",
        }
    }

    fn statements(self, migration: &Migration) -> &[String] {
        match self {
            Self::Utile => &[],
            Self::Before => &migration.before,
            Self::After => &migration.after,
            Self::AfterDataset => &migration.after_dataset,
        }
    }
}

impl FromStr for TestPhase {
    type Err = &'static str;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value {
            "utile" => Ok(Self::Utile),
            "before" => Ok(Self::Before),
            "after" => Ok(Self::After),
            "after-dataset" => Ok(Self::AfterDataset),
            _ => Err("Migration test phase must be utile, before, after or after-dataset"),
        }
    }
}

#[derive(Serialize)]
pub struct TestReport {
    migration: String,
    schema: String,
    phase: TestPhase,
    #[serde(flatten)]
    outcome: Outcome,
}

#[derive(Serialize)]
#[serde(untagged)]
enum Outcome {
    Useful {
        applicable: bool,
    },
    Executed {
        executed_statements: usize,
        rolled_back: bool,
        #[serde(skip_serializing_if = "Option::is_none")]
        event: Option<Event>,
    },
}

pub async fn test_phase(
    connection: &mut PgConnection,
    target: &ddl::Ddl,
    selector: &str,
    phase: TestPhase,
) -> Result<TestReport, DbAdminError> {
    let migration = select(&target.migrations, selector)?;
    if !ddl::valid_schema(&migration.schema) {
        return Err(DbAdminError::Plan(format!(
            "System or invalid migration schema: {}",
            migration.schema,
        )));
    }
    let mut transaction = connection.begin().await?;
    let outcome = run_test(&mut transaction, target, migration, phase).await;
    if let Err(rollback) = transaction.rollback().await {
        return match outcome {
            Err(error) => Err(DbAdminError::Plan(format!(
                "{error}\nCould not roll back migration test: {}",
                DbAdminError::from(rollback),
            ))),
            Ok(_) => Err(rollback.into()),
        };
    }
    Ok(TestReport {
        migration: migration.name.clone(),
        schema: migration.schema.clone(),
        phase,
        outcome: outcome?,
    })
}

fn select<'a>(migrations: &'a [Migration], selector: &str) -> Result<&'a Migration, DbAdminError> {
    if selector.is_empty() {
        return Err(DbAdminError::Message("Specify a DDL migration name"));
    }
    let mut names = BTreeSet::new();
    if migrations.iter().any(|entry| !names.insert(&entry.name)) {
        return Err(DbAdminError::Message("A DDL migration name is duplicated"));
    }
    if let Some(exact) = migrations.iter().find(|entry| entry.name == selector) {
        return Ok(exact);
    }
    let mut partials = migrations
        .iter()
        .filter(|entry| entry.name.contains(selector));
    let selected = partials
        .next()
        .ok_or_else(|| DbAdminError::Plan(format!("Unknown DDL migration {selector}")))?;
    if partials.next().is_some() {
        return Err(DbAdminError::Plan(format!(
            "Ambiguous DDL migration {selector}; specify an exact migration name",
        )));
    }
    Ok(selected)
}

async fn run_test(
    connection: &mut PgConnection,
    target: &ddl::Ddl,
    migration: &Migration,
    phase: TestPhase,
) -> Result<Outcome, DbAdminError> {
    let mut schemas: BTreeSet<_> = target
        .schemas
        .keys()
        .chain(&target.remove_schemas)
        .cloned()
        .collect();
    schemas.extend(
        target
            .renames
            .iter()
            .map(|rename| rename.subject().schema)
            .filter(|schema| ddl::valid_schema(schema))
            .map(str::to_owned),
    );
    if !schemas.contains(&migration.schema) {
        return Err(DbAdminError::Message("A migration needs a managed schema"));
    }

    if matches!(phase, TestPhase::Utile) {
        sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ, READ ONLY")
            .execute(&mut *connection)
            .await?;
        ddl::use_standard_array_literals(connection).await?;
        let filters = target.reconciliation_filters();
        let mut live = ddl::inspect(connection, &schemas.into_iter().collect::<Vec<_>>()).await?;
        let mut desired = target.clone();
        filters.apply(&mut live);
        filters.apply(&mut desired);
        if filters.selects_foreign_data() {
            filters.apply_foreign_data(&mut desired, true);
        }
        return Ok(Outcome::Useful {
            applicable: migration.applies(&live, &desired)?,
        });
    }

    let hooks = phase.statements(migration);
    if hooks.is_empty() {
        return Err(DbAdminError::Plan(format!(
            "Migration {} has no {} hooks",
            migration.name,
            phase.name(),
        )));
    }
    migration.validate_snapshot_identifiers()?;
    for sql in hooks {
        validate_hook(sql)?;
    }
    let mut event = Event::new(
        Subject::structural(Structural::Migration, &migration.schema, &migration.name),
        Action::Execute,
    );
    let mut blockers = Vec::new();
    event.notify(&target.listeners, &mut blockers);
    if !blockers.is_empty() {
        return Err(DbAdminError::Plan(blockers.join("\n")));
    }

    sqlx::query("SELECT pg_advisory_xact_lock($1)")
        .bind(LOCK_KEY)
        .execute(&mut *connection)
        .await?;
    ddl::use_standard_array_literals(connection).await?;
    triggers::protect_simulated_ddl(connection).await?;
    if !migration.snapshots.is_empty() {
        create_snapshots(connection, target, migration).await?;
    }
    for (index, sql) in hooks.iter().enumerate() {
        ddl::search_path(connection, &migration.schema).await?;
        sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
            .execute(&mut *connection)
            .await
            .map_err(|error| {
                DbAdminError::Plan(format!(
                    "Migration {}.{} {} hook {} failed: {}",
                    migration.schema,
                    migration.name,
                    phase.name(),
                    index + 1,
                    DbAdminError::from(error),
                ))
            })?;
    }
    Ok(Outcome::Executed {
        executed_statements: hooks.len(),
        rolled_back: true,
        event: (!event.listeners.is_empty()).then_some(event),
    })
}

async fn create_snapshots(
    connection: &mut PgConnection,
    target: &ddl::Ddl,
    migration: &Migration,
) -> Result<(), DbAdminError> {
    validate_snapshot_lengths(
        connection,
        migration.snapshots.iter().map(|copy| copy.name.as_str()),
    )
    .await?;
    let mut live = ddl::inspect(connection, std::slice::from_ref(&migration.schema)).await?;
    target.reconciliation_filters().apply(&mut live);
    migration.validate_snapshot_scope(&live)?;
    let sources: BTreeSet<_> = migration
        .snapshots
        .iter()
        .map(|copy| copy.source(&migration.schema))
        .collect();
    for source in sources {
        sqlx::query(sqlx::AssertSqlSafe(format!("LOCK TABLE {source} IN SHARE ROW EXCLUSIVE MODE")))
            .execute(&mut *connection)
            .await?;
    }
    sqlx::query("SELECT set_config($1, 'on', true)")
        .bind(SNAPSHOT_SETTING)
        .execute(&mut *connection)
        .await?;
    ddl::search_path(connection, &migration.schema).await?;
    for snapshot in &migration.snapshots {
        sqlx::query(sqlx::AssertSqlSafe(snapshot.create(&migration.schema)))
            .execute(&mut *connection)
            .await?;
    }
    Ok(())
}
