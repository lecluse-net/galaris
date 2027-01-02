//! Conversation operations on the caller's connection.
use crate::core::events::{Reply, Request};
use sqlx::PgConnection;
use uuid::Uuid;

pub(crate) static MOVE_TOPIC_ITEMS: Request<
    for<'a> fn((&'a mut PgConnection, Uuid, Uuid, i32, &'a [Uuid], bool)) -> Reply<'a, Result<u64, sqlx::Error>>,
> = Request::new("topic.move_topic_items");

pub(crate) async fn move_topic_items(
    db: &mut PgConnection,
    source: Uuid,
    target: Uuid,
    agent: i32,
    ids: &[Uuid],
    voice: bool,
) -> Result<u64, sqlx::Error> {
    #[cfg(test)]
    crate::bind_domain_adapters();
    MOVE_TOPIC_ITEMS.emit((db, source, target, agent, ids, voice)).await
        .map_err(|error| sqlx::Error::Protocol(error.to_string()))?
}

pub(crate) static REASSIGN_RETIRED_TOPIC: Request<
    for<'a> fn((&'a mut PgConnection, Uuid, Option<Uuid>)) -> Reply<'a, Result<u64, sqlx::Error>>,
> = Request::new("topic.reassign_retired_topic");

pub(crate) async fn reassign_retired_topic(
    db: &mut PgConnection,
    source: Uuid,
    replacement: Option<Uuid>,
) -> Result<u64, sqlx::Error> {
    #[cfg(test)]
    crate::bind_domain_adapters();
    REASSIGN_RETIRED_TOPIC.emit((db, source, replacement)).await
        .map_err(|error| sqlx::Error::Protocol(error.to_string()))?
}
