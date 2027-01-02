//! Conversation operations on the caller's connection.
use crate::core::events::{Reply, Request};
use sqlx::PgConnection;
use uuid::Uuid;

pub(crate) static LOCK_VOICE_ROUNDS: Request<
    for<'a> fn((&'a mut PgConnection, Uuid)) -> Reply<'a, Result<Vec<(Uuid, Uuid)>, sqlx::Error>>,
> = Request::new("voice.lock_voice_rounds");

pub(crate) async fn lock_voice_rounds(
    db: &mut PgConnection,
    session: Uuid,
) -> Result<Vec<(Uuid, Uuid)>, sqlx::Error> {
    #[cfg(test)]
    crate::bind_domain_adapters();
    LOCK_VOICE_ROUNDS.emit((db, session)).await
        .map_err(|error| sqlx::Error::Protocol(error.to_string()))?
}

pub(crate) static INTERRUPT_VOICE_ROUNDS: Request<
    for<'a> fn((&'a mut PgConnection, Uuid, bool)) -> Reply<'a, Result<std::collections::HashSet<Uuid>, sqlx::Error>>,
> = Request::new("voice.interrupt_voice_rounds");

pub(crate) async fn interrupt_voice_rounds(
    db: &mut PgConnection,
    session: Uuid,
    administrative: bool,
) -> Result<std::collections::HashSet<Uuid>, sqlx::Error> {
    #[cfg(test)]
    crate::bind_domain_adapters();
    INTERRUPT_VOICE_ROUNDS.emit((db, session, administrative)).await
        .map_err(|error| sqlx::Error::Protocol(error.to_string()))?
}

pub(crate) static DELETE_ROUND_IN: Request<
    for<'a> fn((&'a mut PgConnection, Uuid)) -> Reply<'a, Result<(), sqlx::Error>>,
> = Request::new("voice.delete_round_in");

pub(crate) async fn delete_round_in(db: &mut PgConnection, id: Uuid) -> Result<(), sqlx::Error> {
    #[cfg(test)]
    crate::bind_domain_adapters();
    DELETE_ROUND_IN.emit((db, id)).await
        .map_err(|error| sqlx::Error::Protocol(error.to_string()))?
}
