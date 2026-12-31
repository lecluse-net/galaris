//! The existing stop command for a native text response.

use axum::{
    Json,
    extract::{Path, State},
    http::{HeaderMap, StatusCode},
};
use serde::Deserialize;
use uuid::Uuid;

use crate::{
    app::{
        agent::dialogue::lock_human_dialogue_for_role,
        conversation::round_control::{self, Control, Receipt},
        inference::contracts::InferenceError,
        inference::store::InferenceStore,
        messenger::native_input::{channel_enabled, lock_draft_target},
    },
    core::{
        authorize,
        http::{ApiError, AppState, localized},
        user::Actor,
    },
};

const SEND: &str = "CHAT_SEND";

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum Action {
    Pause,
    Stop,
    Resume,
    Restart,
    Respond,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Command {
    action: Action,
    expected_attempt: i32,
}

pub(super) async fn apply(
    State(state): State<AppState>,
    actor: Actor,
    Path((room, round)): Path<(Uuid, Uuid)>,
    headers: HeaderMap,
    Json(command): Json<Command>,
) -> Result<Json<Receipt>, ApiError> {
    if command.expected_attempt < 0 {
        return Err(ApiError::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            "Invalid conversation attempt.",
        ));
    }
    authorize::require_any(&state.pool, &actor, &headers, &[SEND]).await?;
    let mut db = state.pool.begin().await?;
    let denied = || {
        ApiError::new(
            StatusCode::FORBIDDEN,
            localized(
                &headers,
                [
                    "Chat room access denied.",
                    "Accès au salon refusé.",
                    "没有访问此聊天室的权限。",
                ],
            ),
        )
    };
    if authorize::lock_grant_language(&mut db, &actor, &[SEND])
        .await?
        .is_none()
    {
        return Err(denied());
    }
    let target = lock_draft_target(&mut db, room, actor.user.id)
        .await
        .map_err(control_error)?
        .ok_or_else(&denied)?;
    if !lock_human_dialogue_for_role(&mut db, target.agent_id, actor.user.id, actor.role_id).await?
    {
        return Err(denied());
    }
    if !channel_enabled(&mut db).await? {
        return Err(ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            localized(
                &headers,
                [
                    "Chat is disabled.",
                    "Le Chat est désactivé.",
                    "聊天已停用。",
                ],
            ),
        ));
    }
    let unavailable = || {
        ApiError::new(
            StatusCode::CONFLICT,
            localized(
                &headers,
                [
                    "This command is no longer available for this response. Refresh the conversation.",
                    "Cette commande n’est plus disponible pour cette réponse. Actualisez la conversation.",
                    "此命令已不适用于该回复。请刷新对话。",
                ],
            ),
        )
    };
    let action = match command.action {
        Action::Pause => round_control::Action::Pause,
        Action::Stop => round_control::Action::Stop,
        Action::Resume => round_control::Action::Resume,
        Action::Restart => round_control::Action::Restart,
        Action::Respond => round_control::Action::Respond,
    };
    let store = InferenceStore::new(state.pool.clone());
    match round_control::request(
        &mut db,
        &store,
        room,
        round,
        actor.user.id,
        actor.role_id,
        command.expected_attempt,
        action,
    )
    .await
    .map_err(control_error)?
    {
        Control::Accepted(result) => {
            db.commit().await?;
            Ok(Json(result))
        }
        Control::NotFound => Err(super::not_found(&headers)),
        Control::Unavailable => Err(unavailable()),
        Control::AttemptChanged => Err(ApiError::new(
            StatusCode::CONFLICT,
            localized(
                &headers,
                [
                    "The agent has started another attempt. Refresh the conversation before controlling it.",
                    "L’agent a démarré une nouvelle tentative. Actualisez la conversation avant de la contrôler.",
                    "智能体已开始另一次尝试。请刷新对话后再操作。",
                ],
            ),
        )),
    }
}

fn control_error(error: InferenceError) -> ApiError {
    tracing::warn!(%error, "Native Chat round control failed");
    ApiError::internal()
}
