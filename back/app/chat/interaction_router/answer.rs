//! A button selects a persisted option. It never submits free text or opens
//! a new conversation turn.
use super::*;
use crate::{
    app::{
        messenger::{interaction_answer, native_input},
    },
    core::authorize,
};
use axum::extract::rejection::{JsonRejection, PathRejection};
use serde::Deserialize;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Answer {
    option_id: String,
}

pub(super) async fn capture(
    State(state): State<AppState>,
    LocalizedAccount(actor, headers): LocalizedAccount,
    path: Result<Path<(Uuid, Uuid)>, PathRejection>,
    body: Result<Json<Answer>, JsonRejection>,
) -> Result<Json<interactions::Prompt>, ApiError> {
    authorize::require_any(&state.pool, &actor, &headers, &["CHAT_SEND"]).await?;
    let invalid = || ApiError::new(StatusCode::UNPROCESSABLE_ENTITY, "Invalid Chat choice.");
    let denied = || ApiError::new(StatusCode::FORBIDDEN, "Chat room access denied.");
    let Path((room, id)) = path.map_err(|_| invalid())?;
    let Json(answer) = body.map_err(|_| invalid())?;
    let option = answer.option_id.as_str();
    if !(1..=500).contains(&option.chars().count()) || option.contains('\0') {
        return Err(invalid());
    }

    // The corresponding permission, action and mail endpoints require a live
    // interactive session. A Chat button must enforce those same constraints.
    actor.require_web_session(&headers)?;
    let mut db = state.pool.begin().await?;
    crate::app::work::execution::lock_chat_approval(&mut db, room, id, actor.user.id).await?;
    actor.lock_web_session(&mut db, &headers).await?;
    let language = authorize::lock_grant_language(&mut db, &actor, &["CHAT_SEND"])
        .await?
        .ok_or_else(denied)?;
    let agent = interaction_answer::lock_room(&mut db, room, actor.user.id)
        .await?
        .ok_or_else(denied)?;
    if !lock_human_dialogue_for_role(&mut db, agent, actor.user.id, actor.role_id).await? {
        return Err(denied());
    }
    if !native_input::channel_enabled(&mut db).await? {
        return Err(ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "Chat is disabled.",
        ));
    }
    let unavailable = || ApiError::new(StatusCode::CONFLICT, "The room agent is unavailable.");
    let target = native_input::text_target(&mut db, room, actor.user.id)
        .await
        .map_err(|_| ApiError::internal())?
        .ok_or_else(unavailable)?;
    if target.agent_id != agent || !native_input::target_enabled(&mut db, &target).await? {
        return Err(unavailable());
    }
    let mail = interaction_answer::capture(
        &mut db,
        state.encryption.as_deref(),
        &actor,
        &target,
        id,
        option,
        language.as_deref(),
    )
    .await?;
    let captured = interactions::read(&mut db, &actor, room, id)
        .await?
        .ok_or_else(ApiError::internal)?;
    db.commit().await?;

    if let Some(claim) = mail {
        // Never hold the journal transaction while the mail provider runs.
        crate::bridge::mail::answer_approval(
            &state,
            &actor,
            &headers,
            agent,
            id,
            claim.token,
            &claim.metadata,
            option,
        )
        .await?;
        // The mail review crossed a transaction boundary. Recheck the
        // original sender's grant and membership before returning the result.
        let mut db = state.pool.begin().await?;
        if authorize::lock_grant_language(&mut db, &actor, &["CHAT_SEND"]).await?.is_none()
            || direct_room_agent(&mut db, room, actor.user.id).await? != Some(agent)
            || !lock_human_dialogue_for_role(&mut db, agent, actor.user.id, actor.role_id).await?
        {
            return Err(denied());
        }
        let result = interactions::read(&mut db, &actor, room, id)
            .await?
            .ok_or_else(denied)?;
        db.commit().await?;
        return Ok(Json(result));
    }
    Ok(Json(captured))
}
