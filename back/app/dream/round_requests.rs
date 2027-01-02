//! Conversation operations on the caller's connection.
use crate::core::events::{Reply, Request};
use sqlx::PgConnection;
use uuid::Uuid;

pub(crate) static WORK_ROUNDS: Request<
    for<'a> fn((&'a mut PgConnection, &'a [Uuid])) -> Reply<'a, Result<Vec<Uuid>, sqlx::Error>>,
> = Request::new("dream.work_rounds");

pub(crate) async fn work_rounds(
    db: &mut PgConnection,
    ids: &[Uuid],
) -> Result<Vec<Uuid>, sqlx::Error> {
    #[cfg(test)]
    crate::bind_domain_adapters();
    WORK_ROUNDS.emit((db, ids)).await
        .map_err(|error| sqlx::Error::Protocol(error.to_string()))?
}

pub(crate) static MESSAGE_ROUNDS: Request<
    for<'a> fn((&'a mut PgConnection, Uuid)) -> Reply<'a, Result<Vec<Uuid>, sqlx::Error>>,
> = Request::new("dream.message_rounds");

pub(crate) async fn message_rounds(
    db: &mut PgConnection,
    message: Uuid,
) -> Result<Vec<Uuid>, sqlx::Error> {
    #[cfg(test)]
    crate::bind_domain_adapters();
    MESSAGE_ROUNDS.emit((db, message)).await
        .map_err(|error| sqlx::Error::Protocol(error.to_string()))?
}

pub(crate) static VOICE_ROUNDS: Request<
    for<'a> fn((&'a mut PgConnection, Uuid)) -> Reply<'a, Result<Vec<Uuid>, sqlx::Error>>,
> = Request::new("dream.voice_rounds");

pub(crate) async fn voice_rounds(
    db: &mut PgConnection,
    session: Uuid,
) -> Result<Vec<Uuid>, sqlx::Error> {
    #[cfg(test)]
    crate::bind_domain_adapters();
    VOICE_ROUNDS.emit((db, session)).await
        .map_err(|error| sqlx::Error::Protocol(error.to_string()))?
}

pub(crate) static ROUND_SOURCES: Request<
    for<'a> fn((&'a mut PgConnection, &'a [Uuid])) -> Reply<'a, Result<Vec<(Option<Uuid>, Vec<Uuid>)>, sqlx::Error>>,
> = Request::new("dream.round_sources");

pub(crate) async fn round_sources(
    db: &mut PgConnection,
    ids: &[Uuid],
) -> Result<Vec<(Option<Uuid>, Vec<Uuid>)>, sqlx::Error> {
    #[cfg(test)]
    crate::bind_domain_adapters();
    ROUND_SOURCES.emit((db, ids)).await
        .map_err(|error| sqlx::Error::Protocol(error.to_string()))?
}

pub(crate) static APPLY_LIVE_TOPIC: Request<
    for<'a> fn((&'a mut PgConnection, Uuid, i32, i32, Uuid)) -> Reply<'a, Result<Vec<Uuid>, sqlx::Error>>,
> = Request::new("dream.apply_live_topic");

pub(crate) async fn apply_live_topic(
    db: &mut PgConnection,
    message: Uuid,
    agent: i32,
    requester: i32,
    topic: Uuid,
) -> Result<Vec<Uuid>, sqlx::Error> {
    #[cfg(test)]
    crate::bind_domain_adapters();
    APPLY_LIVE_TOPIC.emit((db, message, agent, requester, topic)).await
        .map_err(|error| sqlx::Error::Protocol(error.to_string()))?
}
