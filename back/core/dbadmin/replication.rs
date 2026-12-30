use serde::Serialize;
use sqlx::{Connection, PgConnection};

use super::{
    DbAdminError, LOCK_KEY,
    ddl::{ident, subscription},
};

#[derive(Debug, Serialize, sqlx::FromRow)]
pub struct LogicalSlot {
    name: String,
    plugin: String,
    active: bool,
    two_phase: bool,
    failover: bool,
    restart_lsn: Option<String>,
    confirmed_flush_lsn: Option<String>,
}

pub async fn slots(connection: &mut PgConnection) -> Result<Vec<LogicalSlot>, DbAdminError> {
    Ok(sqlx::query_as(
        "SELECT slot_name::text AS name, plugin::text, active, two_phase, failover,
                restart_lsn::text, confirmed_flush_lsn::text
         FROM pg_replication_slots
         WHERE slot_type = 'logical' AND database = current_database() ORDER BY slot_name",
    )
    .fetch_all(connection)
    .await?)
}

pub enum SlotChange {
    Create { two_phase: bool, failover: bool },
    Drop,
}

pub async fn change_slot(
    connection: &mut PgConnection,
    name: &str,
    change: SlotChange,
) -> Result<bool, DbAdminError> {
    if !subscription::valid_slot(name) {
        return Err(DbAdminError::Message(
            "Invalid PostgreSQL replication slot name",
        ));
    }
    let mut transaction = connection.begin().await?;
    sqlx::query("SELECT pg_advisory_xact_lock($1)")
        .bind(LOCK_KEY)
        .execute(&mut *transaction)
        .await?;
    let existing: Option<(bool, bool, Option<String>, bool, bool, bool)> = sqlx::query_as(
        "SELECT coalesce(database = current_database(), false), slot_type = 'logical',
                plugin::text, two_phase, failover, temporary
         FROM pg_replication_slots WHERE slot_name = $1",
    )
    .bind(name)
    .fetch_optional(&mut *transaction)
    .await?;
    let changed = match (existing, change) {
        (
            None,
            SlotChange::Create {
                two_phase,
                failover,
            },
        ) => {
            sqlx::query("SELECT FROM pg_create_logical_replication_slot($1::text::name, 'pgoutput', false, $2, $3)")
                .bind(name)
                .bind(two_phase)
                .bind(failover)
                .execute(&mut *transaction)
                .await?;
            true
        }
        (
            Some((true, true, Some(plugin), old_two_phase, old_failover, false)),
            SlotChange::Create {
                two_phase,
                failover,
            },
        ) if plugin == "pgoutput" && old_two_phase == two_phase && old_failover == failover => {
            false
        }
        (Some((true, true, _, _, _, false)), SlotChange::Drop) => {
            sqlx::query("SELECT pg_drop_replication_slot($1::text::name)")
                .bind(name)
                .execute(&mut *transaction)
                .await?;
            true
        }
        (None, SlotChange::Drop) => false,
        _ => {
            return Err(DbAdminError::Message(
                "Replication slot exists with a different database, kind, or configuration",
            ));
        }
    };
    transaction.commit().await?;
    Ok(changed)
}

pub enum SubscriptionOperation {
    Refresh { copy_data: bool },
    Failover(bool),
}

pub async fn operate(
    connection: &mut PgConnection,
    name: &str,
    operation: SubscriptionOperation,
) -> Result<bool, DbAdminError> {
    let subscriptions = subscription::inspect(connection).await?;
    let target = subscriptions.get(name).ok_or(DbAdminError::Message(
        "PostgreSQL subscription does not exist in this database",
    ))?;
    let clause = match operation {
        SubscriptionOperation::Refresh { copy_data } => {
            format!("REFRESH PUBLICATION WITH (copy_data = {copy_data})")
        }
        SubscriptionOperation::Failover(enabled) if enabled != target.failover => {
            format!("SET (failover = {enabled})")
        }
        _ => return Ok(false),
    };
    sqlx::query(sqlx::AssertSqlSafe(format!("ALTER SUBSCRIPTION {} {clause}", ident(name))))
        .execute(connection)
        .await?;
    Ok(true)
}
