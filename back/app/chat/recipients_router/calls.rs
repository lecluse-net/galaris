//! Browser-call discovery and WebRTC configuration.
pub(in crate::app::chat) mod relay;

#[cfg(test)]
use super::*;
#[cfg(test)]
use crate::app::voice::browser;
#[cfg(test)]
use axum::{Extension, http::header::CACHE_CONTROL, response::IntoResponse};
#[cfg(test)]
use relay::{IceServer, Relay};
#[cfg(test)]
use std::sync::Arc;

#[cfg(test)]
pub(super) fn routes() -> Router<AppState> {
    configured(|key, default| std::env::var(key).unwrap_or_else(|_| default.to_owned()))
}

#[cfg(test)]
pub(super) fn configured(get_setting: impl Fn(&str, &str) -> String) -> Router<AppState> {
    Router::new()
        .route("/api/chat/rooms/{room_id}/calls/status", get(status))
        .layer(Extension(Arc::new(Relay::configured(get_setting))))
}

#[derive(Serialize)]
#[cfg(test)]
struct Status {
    available: bool,
    ice_servers: Vec<IceServer>,
}

#[cfg(test)]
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
        && browser::profile::browser_available(
            &mut db,
            agent,
            actor.user.id,
            state.encryption.as_deref(),
        )
        .await?;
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

#[cfg(test)]
async fn room_ready(db: &mut Transaction<'_, Postgres>, room: Uuid) -> Result<bool, sqlx::Error> {
    Ok(crate::app::voice::browser::channel(db, room)
        .await?
        .is_some())
}
