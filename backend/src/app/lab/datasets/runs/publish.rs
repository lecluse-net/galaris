use crate::core::{http::ApiError, websocket};
use serde_json::json;
use sqlx::PgConnection;
use uuid::Uuid;

/// PostgreSQL releases this hint only once the queued run is committed.
/// The scheduler still claims work from durable state on its periodic tick.
pub(super) async fn publish(db: &mut PgConnection, id: Uuid) -> Result<(), ApiError> {
    websocket::notify(db, "lab.wake", None, json!({"id": id})).await?;
    Ok(())
}
