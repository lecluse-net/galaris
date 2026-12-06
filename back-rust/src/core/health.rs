use std::time::Duration;

use axum::{Json, Router, extract::State, http::StatusCode, routing::get};
use serde::Serialize;
use sqlx::PgPool;
use tokio::time::timeout;

#[derive(Serialize)]
struct Health {
    status: &'static str,
}

pub fn routes(pool: PgPool) -> Router {
    Router::new()
        .route("/api/health", get(live))
        .route("/api/health/live", get(live))
        .route("/api/health/ready", get(ready))
        .with_state(pool)
}

async fn live() -> Json<Health> {
    Json(Health { status: "ok" })
}

async fn ready(State(pool): State<PgPool>) -> (StatusCode, Json<Health>) {
    match timeout(
        Duration::from_secs(3),
        sqlx::query("SELECT 1").execute(&pool),
    )
    .await
    {
        Ok(Ok(_)) => (StatusCode::OK, Json(Health { status: "ready" })),
        Ok(Err(error)) => {
            // Driver messages may contain operator configuration. Keep the error class and SQLSTATE.
            match &error {
                sqlx::Error::Database(cause) => {
                    tracing::warn!(sqlstate = ?cause.code(), "PostgreSQL readiness query failed")
                }
                sqlx::Error::Io(cause) => {
                    tracing::warn!(kind = ?cause.kind(), "PostgreSQL connection failed")
                }
                sqlx::Error::PoolTimedOut => {
                    tracing::warn!("PostgreSQL pool acquisition timed out")
                }
                _ => tracing::warn!("PostgreSQL readiness failed"),
            }
            (
                StatusCode::SERVICE_UNAVAILABLE,
                Json(Health {
                    status: "not_ready",
                }),
            )
        }
        Err(_) => {
            tracing::warn!("PostgreSQL readiness deadline exceeded");
            (
                StatusCode::SERVICE_UNAVAILABLE,
                Json(Health {
                    status: "not_ready",
                }),
            )
        }
    }
}
