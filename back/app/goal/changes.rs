//! Stage dependent work before commit so a rollback also removes the request.
use crate::core::events::{Reply, Request};
use sqlx::PgConnection;
use uuid::Uuid;

pub(crate) static STAGE: Request<
    for<'a> fn((&'a mut PgConnection, &'a [Uuid])) -> Reply<'a, Result<(), sqlx::Error>>,
> = Request::new("goal.stage_changes");

pub(crate) async fn stage(db: &mut PgConnection, ids: &[Uuid]) -> Result<(), sqlx::Error> {
    #[cfg(test)]
    crate::bind_domain_adapters();
    STAGE.emit((db, ids)).await
        .map_err(|error| sqlx::Error::Protocol(error.to_string()))?
}
