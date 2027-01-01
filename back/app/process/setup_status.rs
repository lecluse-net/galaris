use crate::app::process::persistence::setup_status as statements;
use sqlx::PgConnection;

/// Whether one non-deleted definition belongs to this management scope.
/// Definitions without an assigned Agent are counted for every manager.
pub async fn has_configured_processes(
    db: &mut PgConnection,
    owner: Option<i32>,
) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar(
        statements::HAS_CONFIGURED_PROCESSES_SELECT_DEFINITIONS,
    )
    .bind(owner)
    .fetch_one(db)
    .await
}
