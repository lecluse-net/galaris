//! Activity indicators for the current user's personal text conversations.

use axum::{Json, Router, extract::State, http::HeaderMap, routing::get};

use super::recipients_router::authorize_snapshot;
use crate::{
    app::conversation::activity,
    core::{
        http::{ApiError, AppState},
        user::Actor,
    },
};

pub(crate) fn routes() -> Router<AppState> {
    Router::new().route("/api/chat/rooms/active-agents", get(read))
}

async fn read(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
) -> Result<Json<Vec<i32>>, ApiError> {
    let mut db = authorize_snapshot(&state, &actor, &headers, &["CHAT_ACCESS"]).await?;
    let agents = activity::active_agents(&mut db, actor.user.id, actor.role_id).await?;
    db.commit().await?;
    Ok(Json(agents))
}

#[cfg(test)]
#[path = "tests/active_agents/mod.rs"]
mod tests;
