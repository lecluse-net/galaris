//! Internal PostgreSQL notifications are delivered only after commit.
use sqlx::PgConnection;

pub(crate) const AVAILABILITY_CHANGED: &str = "connection.availability_changed";

pub(super) async fn changed(
    db: &mut PgConnection,
    connection: i32,
    active: bool,
) -> Result<(), sqlx::Error> {
    sqlx::query("SELECT pg_catalog.pg_notify($1, json_build_array($2::int, $3::bool)::text)")
        .bind(AVAILABILITY_CHANGED)
        .bind(connection)
        .bind(active)
        .execute(db)
        .await?;
    Ok(())
}
