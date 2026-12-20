//! Browser-call discovery while Python owns WebRTC. The live call identifier
//! and start time belong to its process-local call manager, not voice_sessions.
pub(in crate::app::chat) mod relay;

use super::*;
use crate::{
    app::{agent, llm::setup_status},
    core::params::crypto::Encryption,
};
use axum::{Extension, http::header::CACHE_CONTROL, response::IntoResponse};
use relay::{IceServer, Relay};
use sqlx::PgConnection;
use std::sync::Arc;

pub(super) fn routes() -> Router<AppState> {
    configured(|key, default| std::env::var(key).unwrap_or_else(|_| default.to_owned()))
}

pub(super) fn configured(get_setting: impl Fn(&str, &str) -> String) -> Router<AppState> {
    Router::new()
        .route("/api/chat/rooms/{room_id}/calls/status", get(status))
        .layer(Extension(Arc::new(Relay::configured(get_setting))))
}

#[derive(Serialize)]
struct Status {
    available: bool,
    ice_servers: Vec<IceServer>,
}

async fn status(
    State(state): State<AppState>,
    LocalizedAccount(actor, headers): LocalizedAccount,
    Path(room): Path<Uuid>,
    Extension(relay): Extension<Arc<Relay>>,
) -> Result<impl IntoResponse, ApiError> {
    let (mut db, agent) =
        authorize_direct_room(&state, &actor, &headers, room, CALL, StatusCode::NOT_FOUND).await?;
    let available = relay.available
        && room_ready(&mut db, room).await?
        && voice_ready(&mut db, agent, state.encryption.as_deref()).await?;
    db.commit().await?;
    let ice_servers = relay.servers(actor.user.id, chrono::Utc::now().timestamp());
    Ok((
        [(CACHE_CONTROL, "private, no-store")],
        Json(Status {
            available,
            ice_servers,
        }),
    ))
}

async fn room_ready(db: &mut Transaction<'_, Postgres>, room: Uuid) -> Result<bool, sqlx::Error> {
    Ok(crate::app::voice::browser::channel(db, room).await?.is_some())
}

async fn voice_ready(
    db: &mut PgConnection,
    agent: i32,
    encryption: Option<&Encryption>,
) -> Result<bool, sqlx::Error> {
    let (voice, profile) = agent::voice_profile(&mut *db, agent).await?;
    let Some((model, mode, _)) = voice.as_deref().and_then(|v| agent::voice_selection(v.trim())) else {
        return Ok(false);
    };
    if mode == "realtime_conversation" {
        return setup_status::realtime_ready(db, model).await;
    }
    if setup_status::speech_agents(db, &[agent]).await?.is_empty() {
        return Ok(false);
    }
    setup_status::transcription_ready(db, profile, encryption).await
}
