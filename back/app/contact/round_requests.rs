//! Conversation operations on the caller's connection.
use crate::core::events::{Reply, Request};
use sqlx::PgConnection;
use uuid::Uuid;

pub(crate) static ROUND_REQUESTER: Request<
    for<'a> fn((&'a mut PgConnection, Uuid, i32)) -> Reply<'a, Result<Option<Option<i32>>, sqlx::Error>>,
> = Request::new("contact.round_requester");

pub(crate) async fn round_requester(
    db: &mut PgConnection,
    source: Uuid,
    agent: i32,
) -> Result<Option<Option<i32>>, sqlx::Error> {
    #[cfg(test)]
    crate::bind_domain_adapters();
    ROUND_REQUESTER.emit((db, source, agent)).await
        .map_err(|error| sqlx::Error::Protocol(error.to_string()))?
}
