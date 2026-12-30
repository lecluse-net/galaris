//! Internal choices belong to the human owner of a direct Chat room.
//! Keep historical decisions readable while the connection is offline.
use super::history_router::{RoomReadError, read_room_snapshot};
use crate::{
    app::{
        agent::dialogue::lock_human_dialogue_for_role,
        messenger::native_history::{direct_room_agent, interactions},
    },
    core::{
        http::{ApiError, AppState},
        user::LocalizedAccount,
    },
};
use axum::{
    Json, Router,
    extract::{Path, State},
    http::StatusCode,
    routing::{get, post},
};
use uuid::Uuid;

mod answer;
mod mcp_apps;

pub(super) fn routes() -> Router<AppState> {
    Router::new()
        .route(
            "/api/chat/rooms/{room_id}/messages/{message_id}/mcp-apps/{presentation_id}",
            get(mcp_apps::open).post(mcp_apps::filter),
        )
        .route(
            "/api/chat/rooms/{room_id}/interactions/{interaction_id}",
            get(read),
        )
        .route(
            "/api/chat/rooms/{room_id}/interactions/{interaction_id}/answer",
            post(answer::capture),
        )
}

async fn read(
    State(state): State<AppState>,
    LocalizedAccount(actor, headers): LocalizedAccount,
    Path((room, interaction)): Path<(String, String)>,
) -> Result<Json<interactions::Prompt>, ApiError> {
    let invalid = || {
        ApiError::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            "Invalid Chat interaction identifier",
        )
    };
    let room = room.parse::<Uuid>().map_err(|_| invalid())?;
    let interaction = interaction.parse::<Uuid>().map_err(|_| invalid())?;
    read_room_snapshot(
        &state,
        &actor,
        &headers,
        room,
        None,
        move |db, _, actor, _| {
            Box::pin(async move {
                let denied = || {
                    RoomReadError::Api(ApiError::new(
                        StatusCode::FORBIDDEN,
                        "Chat room access denied.",
                    ))
                };
                let agent = direct_room_agent(db, room, actor.user.id)
                    .await?
                    .ok_or_else(denied)?;
                if !lock_human_dialogue_for_role(db, agent, actor.user.id, actor.role_id).await? {
                    return Err(denied());
                }
                interactions::read(db, actor, room, interaction)
                    .await?
                    .map(Json)
                    .ok_or_else(|| {
                        RoomReadError::Api(ApiError::new(
                            StatusCode::NOT_FOUND,
                            "Resource not found.",
                        ))
                    })
            })
        },
    )
    .await
}

#[cfg(test)]
#[path = "tests/interaction_router/mod.rs"]
mod tests;

#[cfg(test)]
pub(crate) use tests::decision::exercise_decision;
