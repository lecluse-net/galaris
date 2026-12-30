//! Mandatory native Services for the packaged documentation read path.

use sqlx::PgConnection;

use crate::core::dbadmin::DbAdminError;

#[cfg(test)]
#[path = "tests/builtin_documentation/mod.rs"]
mod tests;

pub(super) const GALARIS: &str = "galaris";
pub(super) const FILE_SHARING: &str = "file_sharing";

pub(super) async fn synchronize(db: &mut PgConnection) -> Result<(), DbAdminError> {
    // Reconcile on each DbAdmin run, not only on a schema or version transition.
    // Explicit Service/Connection policies and parameter values are not dataset rows.
    sqlx::query(include_str!("builtin_documentation_v1.sql"))
        .bind(GALARIS)
        .bind(FILE_SHARING)
        .execute(&mut *db)
        .await?;
    Ok(())
}
