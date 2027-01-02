//! Compose the personal workspace HTTP and delegated MCP entry points for integration tests.
use crate::{app::{calendar, connection, contact::{self, mcp}}, core::http::AppState};
use serde_json::Value;

pub(crate) fn routes() -> axum::Router<AppState> {
    connection::routes().merge(contact::routes()).merge(calendar::routes())
}

pub(crate) async fn read_contact(
    pool: &sqlx::PgPool,
    agent: i32,
    input: Value,
) -> Result<Value, mcp::ReadError> {
    let mut tx = pool.begin().await.unwrap();
    let permit = mcp::authorize(&mut tx, agent, mcp::Tool::Get).await.ok().unwrap();
    let result = permit.call(&mut tx, input.as_object().unwrap().clone()).await;
    tx.commit().await.unwrap();
    result
}

pub(crate) fn administration_routes() -> axum::Router<AppState> {
    connection::test_routes("https://app.example.invalid".into()).merge(crate::app::services::routes())
}
