use axum::{Json, Router, extract::State, routing::get};

use super::overview::{self, Overview};
use crate::core::{
    http::{ApiError, AppState},
    user::Actor,
};

pub fn routes(queries: super::Queries) -> Router<AppState> {
    Router::new().route("/api/onboarding/overview", get(move |state, actor| get_overview(state, actor, queries)))
}

async fn get_overview(
    State(state): State<AppState>,
    actor: Actor,
    queries: super::Queries,
) -> Result<Json<Overview>, ApiError> {
    // Keep ownership, privileges and configuration in the same read snapshot.
    let mut tx = state.pool
        .begin_with("BEGIN ISOLATION LEVEL REPEATABLE READ READ ONLY")
        .await?;
    let response = overview::load(&mut tx, &actor, queries).await?;
    tx.commit().await?;
    Ok(Json(response))
}

#[cfg(all(test, galaris_server))]
#[path = "tests/router/mod.rs"]
mod tests;
