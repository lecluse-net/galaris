//! Contact owns directory locking and checks the agent's access on this connection.
use crate::core::events::{Reply, Request};
use sqlx::PgConnection;
use uuid::Uuid;

pub(crate) static VALIDATE: Request<
    for<'a> fn((&'a mut PgConnection, i32, Uuid)) -> Reply<'a, Result<bool, sqlx::Error>>,
> = Request::new("calendar.validate_contact");

pub(super) async fn validate(
    db: &mut PgConnection,
    agent: i32,
    contact: Uuid,
) -> Result<bool, sqlx::Error> {
    #[cfg(test)]
    crate::bind_domain_adapters();
    VALIDATE.emit((db, agent, contact)).await
        .map_err(|error| sqlx::Error::Protocol(error.to_string()))?
}
