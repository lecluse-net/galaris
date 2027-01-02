//! Typed requests to Conversation. Each operation runs on the caller’s transaction.
use crate::core::events::{Request, Reply};
use uuid::Uuid;
use sqlx::PgConnection;
use crate::app::inference::contracts::InferenceError;

pub(crate) static INSPECT_ROUND: Request<
    for<'a> fn((&'a mut PgConnection, Option<i32>, Option<&'a [i32]>, Uuid)) -> Reply<'a, Result<String, InferenceError>>,
> = Request::new("lab.inspect_round");

pub(crate) async fn inspect_round(
    db: &mut PgConnection,
    owner: Option<i32>,
    members: Option<&[i32]>,
    round: Uuid,
) -> Result<String, InferenceError> {
    #[cfg(test)]
    crate::bind_domain_adapters();
    INSPECT_ROUND.emit((db, owner, members, round)).await
        .map_err(|_| InferenceError::Storage)?
}
