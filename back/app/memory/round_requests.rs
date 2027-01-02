//! Conversation operations on the caller's connection.
use crate::core::events::{Reply, Request};
use sqlx::PgConnection;
use uuid::Uuid;

pub(crate) static MEMORY_SCOPE: Request<
    for<'a> fn((&'a mut PgConnection, i32, Uuid, i32, bool)) -> Reply<'a, Result<Option<(Option<Uuid>, Option<Uuid>)>, sqlx::Error>>,
> = Request::new("memory.memory_scope");

pub(crate) async fn memory_scope(
    db: &mut PgConnection,
    agent: i32,
    id: Uuid,
    user: i32,
    deep: bool,
) -> Result<Option<(Option<Uuid>, Option<Uuid>)>, sqlx::Error> {
    #[cfg(test)]
    crate::bind_domain_adapters();
    MEMORY_SCOPE.emit((db, agent, id, user, deep)).await
        .map_err(|error| sqlx::Error::Protocol(error.to_string()))?
}
