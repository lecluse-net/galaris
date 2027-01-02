//! Internal PostgreSQL notifications are delivered only after commit.
use sqlx::PgConnection;

pub const AVAILABILITY_CHANGED: &str = "connection.availability_changed";

// Resolve pending requests while the account is still locked. After commit a
// fast reactivation could already have created another batch of requests.
pub static DENY_PENDING: crate::core::events::Request<
    for<'a> fn((&'a mut PgConnection, i32)) -> crate::core::events::Reply<'a, Result<(), sqlx::Error>>,
> = crate::core::events::Request::new("connection.deny_pending");

pub(super) async fn deny_pending(db: &mut PgConnection, id: i32) -> Result<(), sqlx::Error> {
    #[cfg(all(test, galaris_server))]
    crate::bind_administration();
    DENY_PENDING.emit((db, id)).await.map_err(|error| sqlx::Error::Protocol(error.to_string()))?
}

pub(super) async fn changed(
    db: &mut PgConnection,
    connection: i32,
    active: bool,
) -> Result<(), sqlx::Error> {
    if !active {
        deny_pending(db, connection).await?;
    }
    sqlx::query("SELECT pg_catalog.pg_notify($1, json_build_array($2::int, $3::bool)::text)")
        .bind(AVAILABILITY_CHANGED)
        .bind(connection)
        .bind(active)
        .execute(db)
        .await?;
    Ok(())
}
