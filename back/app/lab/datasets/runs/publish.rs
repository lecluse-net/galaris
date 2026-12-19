use crate::core::{http::ApiError, websocket};
use serde_json::json;
use sqlx::PgConnection;
use uuid::Uuid;

/// PostgreSQL releases this hint only once the queued run is committed.
/// The scheduler also checks durable state if a notice is lost.
pub(super) async fn publish(db: &mut PgConnection, id: Uuid) -> Result<(), ApiError> {
    websocket::notify(db, crate::app::lab::scheduler::EVALUATIONS, None, json!({"id": id})).await?;
    Ok(())
}
