use serde::Serialize;
use sqlx::{Connection, PgConnection};

use super::{
    DbAdminError, LOCK_KEY,
    ddl::Filters,
    driver::postgresql::{
        ident,
        triggers::{TriggerMode, first_missing_schema, user_triggers},
        valid_schema,
    },
};

#[derive(Serialize)]
pub struct Change {
    schema: String,
    table: String,
    name: String,
    previous: TriggerMode,
    mode: TriggerMode,
}

pub async fn set_enabled(
    connection: &mut PgConnection,
    schemas: &[String],
    filters: &Filters,
    enabled: bool,
    dry_run: bool,
) -> Result<Vec<Change>, DbAdminError> {
    if schemas.is_empty() || schemas.iter().any(|name| !valid_schema(name)) {
        return Err(DbAdminError::Message("Specify one or more user schemas"));
    }
    let mut transaction = connection.begin().await?;
    sqlx::query("SELECT pg_advisory_xact_lock($1)")
        .bind(LOCK_KEY)
        .execute(&mut *transaction)
        .await?;
    if let Some(schema) = first_missing_schema(&mut transaction, schemas).await? {
        return Err(DbAdminError::Plan(format!(
            "PostgreSQL schema {} does not exist",
            ident(&schema)
        )));
    }
    let mode = if enabled {
        TriggerMode::Enabled
    } else {
        TriggerMode::Disabled
    };
    let mut changes = Vec::new();
    for trigger in user_triggers(&mut transaction, schemas).await? {
        if !filters.matches_trigger(&trigger.schema, &trigger.table, &trigger.name) {
            continue;
        }
        let previous = trigger.mode()?;
        if previous == mode {
            continue;
        }
        trigger.validate_change()?;
        if !dry_run {
            trigger.set_mode(&mut transaction, mode).await?;
        }
        changes.push(Change {
            schema: trigger.schema,
            table: trigger.table,
            name: trigger.name,
            previous,
            mode,
        });
    }
    transaction.commit().await?;
    Ok(changes)
}
