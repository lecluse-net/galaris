//! Typed requests to Conversation. Each operation runs on the caller’s transaction.
use crate::core::events::{Request, Reply};
use uuid::Uuid;
use chrono::{DateTime, Utc};
use crate::app::inference::contracts::InferenceError;
type Tx<'a> = sqlx::Transaction<'a, sqlx::Postgres>;

pub(crate) static CHECK_LEASE: Request<
    for<'a> fn((&'a mut Tx<'_>, DateTime<Utc>, Option<DateTime<Utc>>)) -> Reply<'a, Result<(), InferenceError>>,
> = Request::new("mcp.check_lease");

pub(crate) async fn check_lease(
    transaction: &mut Tx<'_>,
    lease_until: DateTime<Utc>,
    terminal_at: Option<DateTime<Utc>>,
) -> Result<(), InferenceError> {
    #[cfg(test)]
    crate::bind_domain_adapters();
    CHECK_LEASE.emit((transaction, lease_until, terminal_at)).await
        .map_err(|_| InferenceError::Storage)?
}

pub(crate) static ROUND_FRENCH: Request<
    for<'a> fn((&'a mut sqlx::PgConnection, Uuid)) -> Reply<'a, Result<bool, sqlx::Error>>,
> = Request::new("mcp.round_french");

pub(crate) async fn round_french(db: &mut sqlx::PgConnection, round_id: Uuid) -> Result<bool, sqlx::Error> {
    #[cfg(test)]
    crate::bind_domain_adapters();
    ROUND_FRENCH.emit((db, round_id)).await
        .map_err(|error| sqlx::Error::Protocol(error.to_string()))?
}

pub(crate) static DIRECT_ROOM_MEMBERS: Request<
    for<'a> fn((&'a mut Tx<'_>, Uuid, i32, i32)) -> Reply<'a, Result<bool, InferenceError>>,
> = Request::new("mcp.direct_room_members");

pub(crate) async fn direct_room_members(
    tx: &mut Tx<'_>,
    room: Uuid,
    agent: i32,
    requester: i32,
) -> Result<bool, InferenceError> {
    #[cfg(test)]
    crate::bind_domain_adapters();
    DIRECT_ROOM_MEMBERS.emit((tx, room, agent, requester)).await
        .map_err(|_| InferenceError::Storage)?
}

pub(crate) static LOCK_CURRENT_INPUT: Request<
    for<'a> fn((&'a mut Tx<'_>, Uuid, Uuid, i32)) -> Reply<'a, Result<bool, InferenceError>>,
> = Request::new("mcp.lock_current_input");

pub(crate) async fn lock_current_input(
    tx: &mut Tx<'_>,
    room: Uuid,
    round: Uuid,
    requester: i32,
) -> Result<bool, InferenceError> {
    #[cfg(test)]
    crate::bind_domain_adapters();
    LOCK_CURRENT_INPUT.emit((tx, room, round, requester)).await
        .map_err(|_| InferenceError::Storage)?
}

pub(crate) static LOCK_REPOSITORY_ORIGIN: Request<
    for<'a> fn((&'a mut Tx<'_>, Uuid, i32, i32)) -> Reply<'a, Result<(Uuid, Uuid, i32), InferenceError>>,
> = Request::new("mcp.lock_repository_origin");

pub(crate) async fn lock_repository_origin(
    tx: &mut Tx<'_>,
    work: Uuid,
    agent: i32,
    user: i32,
) -> Result<(Uuid, Uuid, i32), InferenceError> {
    #[cfg(test)]
    crate::bind_domain_adapters();
    LOCK_REPOSITORY_ORIGIN.emit((tx, work, agent, user)).await
        .map_err(|_| InferenceError::Storage)?
}
