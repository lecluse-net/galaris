use axum::{
    http::header,
    response::{IntoResponse, Response},
};

use super::*;
use crate::app::{agent::management_read::avatar_content, services::management_read as services};

#[cfg(test)]
pub(super) async fn commands(
    State(state): State<AppState>,
    LocalizedAccount(actor, headers): LocalizedAccount,
    Path(room): Path<Uuid>,
) -> Result<Json<ChatCommands>, ApiError> {
    let driver = retry_room_read(|| async {
        let (db, agent) = authorize_commands(&state, &actor, room, &headers).await?;
        db.commit().await?;
        let agent = crate::app::agent::get(&state.pool, agent).await?.ok_or(sqlx::Error::RowNotFound)?;
        Ok(agent.agent_driver.clone())
    })
    .await?;
    let mut commands = vec!["work"];
    if matches!(driver.trim().to_ascii_lowercase().as_str(), "internal" | "claude_embedded") {
        commands.extend(["exec", "plan"]);
    }
    // InternalRoomAccessAssertion accepts only direct rooms.
    commands.extend(["standard", "high", "effort", "approve", "deep"]);
    Ok(Json(ChatCommands { commands }))
}

pub(super) async fn viewers(
    State(state): State<AppState>,
    LocalizedAccount(actor, headers): LocalizedAccount,
) -> Result<Json<Vec<native_recipients::ViewerAgent>>, ApiError> {
    let mut db = authorize_snapshot(&state, &actor, &headers, &["CHAT_IMPERSONATE"]).await?;
    let global =
        authorize::lock_any(&mut db, actor.user.id, actor.role_id, &["AGENT_MANAGE_ALL"]).await?;
    let result = native_recipients::viewer_agents(&mut db, actor.user.id, global).await?;
    db.commit().await?;
    Ok(Json(result))
}

async fn dialogue<'a>(
    state: &'a AppState,
    actor: &Actor,
    headers: &HeaderMap,
    agent: i32,
) -> Result<Transaction<'a, Postgres>, ApiError> {
    let mut db = authorize_snapshot(state, actor, headers, &[ACCESS]).await?;
    if !lock_human_dialogue_for_role(&mut db, agent, actor.user.id, actor.role_id).await? {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            localized(
                headers,
                [
                    "Access denied by assertion rule",
                    "Accès refusé par la règle d’autorisation",
                    "断言规则拒绝访问",
                ],
            ),
        ));
    }
    Ok(db)
}

fn missing() -> ApiError {
    ApiError::new(StatusCode::NOT_FOUND, "Resource not found.")
}

pub(super) async fn avatar(
    State(state): State<AppState>,
    LocalizedAccount(actor, headers): LocalizedAccount,
    Path(agent): Path<i32>,
) -> Result<Response, ApiError> {
    let mut db = dialogue(&state, &actor, &headers, agent).await?;
    let (mime, content) = avatar_content(&mut db, agent).await?.ok_or_else(missing)?;
    db.commit().await?;
    Ok((
        [
            (header::CONTENT_TYPE, mime),
            (header::CACHE_CONTROL, "private, max-age=86400"),
        ],
        content,
    )
        .into_response())
}

#[derive(Serialize)]
pub(super) struct Profile {
    #[serde(flatten)]
    profile: native_recipients::Profile,
    external_services: Vec<services::ConnectedService>,
}

pub(super) async fn profile(
    State(state): State<AppState>,
    LocalizedAccount(actor, headers): LocalizedAccount,
    Path(agent): Path<i32>,
) -> Result<Json<Profile>, ApiError> {
    let mut db = dialogue(&state, &actor, &headers, agent).await?;
    if !channel_enabled(&mut db).await? {
        return Err(ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "Chat is disabled.",
        ));
    }
    let profile = native_recipients::profile(&mut db, agent)
        .await?
        .ok_or_else(missing)?;
    let external_services = services::connected_external_services(&mut db, agent).await?;
    db.commit().await?;
    Ok(Json(Profile {
        profile,
        external_services,
    }))
}
