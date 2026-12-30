//! Preserve the retired Voice service's policies before retiring Conversation.

use std::future::Future;

use sqlx::PgConnection;

use crate::core::dbadmin::DbAdminError;

/// Called in the same DbAdmin action transaction as the Conversation transfer.
pub(crate) fn migrate_legacy_service(
    db: &mut PgConnection,
) -> impl Future<Output = Result<(), DbAdminError>> + Send + '_ {
    async move {
        sqlx::Executor::execute(&mut *db, include_str!("legacy_service_migration.sql")).await?;
        Ok(())
    }
}

#[cfg(test)]
#[path = "tests/legacy_service_migration/mod.rs"]
mod tests;
