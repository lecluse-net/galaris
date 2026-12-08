use axum::{Json, Router, extract::State, routing::get};

use super::overview::{self, Overview};
use crate::core::{
    http::{ApiError, AppState},
    user::Actor,
};

pub(super) fn routes() -> Router<AppState> {
    Router::new().route("/api/onboarding/overview", get(get_overview))
}

async fn get_overview(
    State(state): State<AppState>,
    actor: Actor,
) -> Result<Json<Overview>, ApiError> {
    let mut tx = state.pool.begin().await?;
    // Keep ownership, privileges and configuration in the same read snapshot.
    sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ, READ ONLY")
        .execute(&mut *tx)
        .await?;
    let response = overview::load(&mut tx, &actor).await?;
    tx.commit().await?;
    Ok(Json(response))
}

#[cfg(test)]
mod tests;
