//! Preserve per-account policy while retiring the old media and search Services.

use sqlx::{Executor, PgConnection};

use crate::core::dbadmin::DbAdminError;

pub(super) async fn synchronize(db: &mut PgConnection) -> Result<(), DbAdminError> {
    db.execute(include_str!("legacy_service_families.sql"))
        .await
        .map_err(|error| {
            if let sqlx::Error::Database(cause) = &error
                && cause.code().as_deref() == Some("P0001")
                && cause.message().starts_with("Cannot merge legacy Service family:")
            {
                return DbAdminError::Plan(cause.message().to_owned());
            }
            DbAdminError::from(error)
        })?;
    Ok(())
}
