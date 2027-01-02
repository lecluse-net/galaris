//! Browser call signaling. Room membership and CHAT_CALL are checked on
//! each request. The voice lease and peer live together in one supervisor.
mod audio;
pub(crate) mod incoming;
mod input;
mod network;
#[cfg(not(test))]
pub(crate) use galaris_app_chat::transport;
#[cfg(test)]
pub(crate) mod transport;

use super::recipients_router::{CALL, authorize_direct_room};
use crate::{
    app::{messenger::native_input::channel_enabled, voice::browser},
    core::{
        http::{ApiError, AppState},
        user::LocalizedAccount,
        websocket,
    },
};
use axum::{
    Extension, Json, Router,
    extract::{Path, State},
    http::{StatusCode, header::CACHE_CONTROL},
    response::IntoResponse,
    routing::{delete, get, post},
};
use serde_json::{Value, json};
use std::{
    collections::{HashMap, hash_map::Entry},
    sync::{Arc, Mutex},
};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

#[derive(Clone)]
struct Call {
    agent: i32,
    user: i32,
    connection: i32,
    external: String,
    id: String,
    started: f64,
    peer: transport::Peer,
    stop: CancellationToken,
    stopping: Arc<tokio::sync::Mutex<()>>,
}

struct Runtime {
    network: network::Network,
    rooms: Mutex<HashMap<Uuid, Option<Call>>>,
}

// Reserve before gathering ICE. On an aborted request, only this owner
// removes the reservation and no subsequent peer can be stopped by mistake.
struct Slot {
    runtime: Arc<Runtime>,
    room: Uuid,
}
impl Drop for Slot {
    fn drop(&mut self) {
        self.runtime
            .rooms
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&self.room);
    }
}
impl Runtime {
    fn reserve(self: &Arc<Self>, room: Uuid) -> Result<Slot, ApiError> {
        let mut rooms = self.rooms.lock().map_err(|_| ApiError::internal())?;
        let Entry::Vacant(entry) = rooms.entry(room) else {
            return Err(ApiError::new(
                StatusCode::CONFLICT,
                "A voice call is already active.",
            ));
        };
        entry.insert(None);
        Ok(Slot {
            runtime: self.clone(),
            room,
        })
    }
    async fn current(
        &self,
        db: &mut sqlx::PgConnection,
        room: Uuid,
        agent: i32,
        user: i32,
    ) -> Result<Option<Call>, ApiError> {
        let current = self
            .rooms
            .lock()
            .map_err(|_| ApiError::internal())?
            .get(&room)
            .and_then(Option::as_ref)
            .filter(|c| c.user == user && c.agent == agent && !c.stop.is_cancelled())
            .cloned();
        let Some(call) = current else {
            return Ok(None);
        };
        // A Chat room may be rebound while ICE is still in flight. Its UUID
        // alone cannot authorize signaling on the former connection.
        let matched = crate::app::messenger::native_history::room_binding(
            db, room, call.connection, &call.external,
        )
        .await?;
        Ok((matched && !call.stop.is_cancelled()).then_some(call))
    }
}

pub(super) fn routes() -> Router<AppState> {
    configured(|key, default| std::env::var(key).unwrap_or_else(|_| default.to_owned()))
}
fn configured(settings: impl Fn(&str, &str) -> String) -> Router<AppState> {
    Router::new()
        .route("/api/chat/rooms/{room_id}/calls/status", get(status))
        .route("/api/chat/rooms/{room_id}/calls/active", get(active))
        .route("/api/chat/rooms/{room_id}/calls", post(start))
        .route(
            "/api/chat/rooms/{room_id}/calls/{call_id}/candidates",
            post(candidates),
        )
        .route("/api/chat/rooms/{room_id}/calls/{call_id}", delete(stop))
        .layer(Extension(Arc::new(Runtime {
            network: network::Network::configured(settings),
            rooms: Mutex::new(HashMap::new()),
        })))
}

fn missing() -> ApiError {
    ApiError::new(StatusCode::NOT_FOUND, "Resource not found.")
}

fn signal_error(error: transport::Error) -> ApiError {
    match error {
        transport::Error::Closed => missing(),
        transport::Error::InvalidOffer | transport::Error::InvalidCandidate => {
            ApiError::new(StatusCode::UNPROCESSABLE_ENTITY, "Invalid WebRTC request.")
        }
        transport::Error::Unavailable => ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "The voice relay is temporarily unavailable.",
        ),
    }
}

async fn status(
    State(state): State<AppState>,
    LocalizedAccount(actor, headers): LocalizedAccount,
    Path(room): Path<Uuid>,
    Extension(rt): Extension<Arc<Runtime>>,
) -> Result<impl IntoResponse, ApiError> {
    let (mut tx, agent) =
        authorize_direct_room(&state, &actor, &headers, room, CALL, StatusCode::NOT_FOUND).await?;
    let available = rt.network.available()
        && channel_enabled(&mut tx).await?
        && browser::channel(&mut tx, room).await?.is_some()
        && browser::profile::browser_available(&mut tx, agent, actor.user.id, state.encryption.as_deref()).await?;
    tx.commit().await?;
    let servers = rt.network.servers(actor.user.id);
    Ok((
        [(CACHE_CONTROL, "private, no-store")],
        Json(json!({"available":available,"ice_servers":servers})),
    ))
}

async fn active(
    State(state): State<AppState>,
    LocalizedAccount(actor, headers): LocalizedAccount,
    Path(room): Path<Uuid>,
    Extension(rt): Extension<Arc<Runtime>>,
) -> Result<Json<Option<Value>>, ApiError> {
    let (mut tx, agent) =
        authorize_direct_room(&state, &actor, &headers, room, CALL, StatusCode::NOT_FOUND).await?;
    let result = rt
        .current(&mut tx, room, agent, actor.user.id)
        .await?
        .map(|call| json!({"call_id":call.id,"started_at":call.started}));
    tx.commit().await?;
    Ok(Json(result))
}

async fn start(
    State(state): State<AppState>,
    LocalizedAccount(actor, headers): LocalizedAccount,
    Path(room): Path<Uuid>,
    Extension(rt): Extension<Arc<Runtime>>,
    Json(offer): Json<input::Offer>,
) -> Result<impl IntoResponse, ApiError> {
    let (mut tx, agent) =
        authorize_direct_room(&state, &actor, &headers, room, CALL, StatusCode::NOT_FOUND).await?;
    offer.validate()?;
    if !channel_enabled(&mut tx).await? {
        return Err(ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "Chat is disabled.",
        ));
    }
    if browser::channel(&mut tx, room).await?.is_none() {
        return Err(missing());
    }
    if !rt.network.available()
        || !browser::profile::browser_available(&mut tx, agent, actor.user.id, state.encryption.as_deref()).await?
    {
        return Err(ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "Agent voice calling is not configured.",
        ));
    }
    tx.commit().await?;
    let slot = rt.reserve(room)?;
    let user = actor.user.id;
    let (peer, sdp, audio) =
        transport::accept(&offer.sdp, rt.network.backend(&format!("user:{user}")))
            .await
            .map_err(signal_error)?;
    let answer = match rt.network.answer(sdp) {
        Ok(answer) => answer,
        Err(error) => {
            peer.close().await;
            return Err(error);
        }
    };

    // From admission onwards the request may disappear without leaving a
    // session behind. No DB lock is held during ICE or provider negotiation.
    let (ready, received) = tokio::sync::oneshot::channel();
    tokio::spawn(async move {
        let mut session = match browser::start(&state, actor, &headers, room).await {
            Ok(session) => session,
            Err(error) => {
                let _ = ready.send(Err(error));
                peer.close().await;
                return;
            }
        };
        let stop = CancellationToken::new();
        let id = session.call_id.clone();
        let failed = if session.agent != agent || session.user != user || session.room != room {
            let _ = ready.send(Err(missing()));
            true
        } else {
            let call = Call {
                agent,
                user,
                connection: session.connection,
                external: session.external.clone(),
                id: id.clone(),
                started: session.started_at,
                peer: peer.clone(),
                stop: stop.clone(),
                stopping: Arc::new(tokio::sync::Mutex::new(())),
            };
            slot.runtime
                .rooms
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(room, Some(call));
            if ready.send(Ok(id)).is_err() {
                false
            } else {
                let pipeline = session.pipeline(&offer.language);
                let stream = async {
                    if !peer.connected().await {
                        return true;
                    }
                    if pipeline.uses_synthesis() {
                        return audio::pipeline::run(audio, pipeline).await.is_err();
                    }
                    let Ok(provider) = browser::profile::open(true, &state, agent, &offer.language).await
                    else {
                        return true;
                    };
                    audio::run(audio, provider, Some(pipeline)).await.is_err()
                };
                tokio::select! {
                    biased;
                    _=state.shutdown.cancelled()=>false,
                    _=stop.cancelled()=>false,
                    _=session.revoked(&state.pool)=>false,
                    _=peer.ended()=>false,
                    failed=stream=>failed,
                }
            }
        };
        stop.cancel();
        peer.close().await;
        if session.finish(&state.pool, failed).await.is_err() {
            tracing::warn!(%room,"Could not finalize browser voice session");
        }
        drop(slot);
    });
    let id = received.await.map_err(|_| ApiError::internal())??;
    Ok((
        StatusCode::CREATED,
        Json(json!({"call_id":id,"sdp":answer,"type":"answer","created":true})),
    ))
}

async fn candidates(
    State(state): State<AppState>,
    LocalizedAccount(actor, headers): LocalizedAccount,
    Path((room, id)): Path<(Uuid, String)>,
    Extension(rt): Extension<Arc<Runtime>>,
    Json(items): Json<input::Candidates>,
) -> Result<Json<Value>, ApiError> {
    let (mut tx, agent) =
        authorize_direct_room(&state, &actor, &headers, room, CALL, StatusCode::NOT_FOUND).await?;
    let items = items.validated()?;
    let call = rt
        .current(&mut tx, room, agent, actor.user.id)
        .await?
        .filter(|c| c.id == id)
        .ok_or_else(missing)?;
    tx.commit().await?;
    for item in items {
        tokio::select! {
            biased;
            _=call.stop.cancelled()=>return Err(missing()),
            result=call.peer.candidate(item.candidate.as_deref(),item.sdp_mid,item.sdp_m_line_index)=>result.map_err(signal_error)?,
        }
    }
    Ok(Json(json!({"ok":true})))
}

async fn stop(
    State(state): State<AppState>,
    LocalizedAccount(actor, headers): LocalizedAccount,
    Path((room, id)): Path<(Uuid, String)>,
    Extension(rt): Extension<Arc<Runtime>>,
) -> Result<Json<Value>, ApiError> {
    let (mut tx, agent) =
        authorize_direct_room(&state, &actor, &headers, room, CALL, StatusCode::NOT_FOUND).await?;
    if let Some(call) = rt
        .current(&mut tx, room, agent, actor.user.id)
        .await?
        .filter(|c| c.id == id)
    {
        let _stopping = call.stopping.lock().await;
        if call.stop.is_cancelled() {
            return Ok(Json(json!({"ok":true})));
        }
        websocket::notify(
            &mut tx,
            "chat.call",
            Some(&format!("ChatRoom:{room}")),
            json!({"room_id":room,"call_id":id,"status":"stopping"}),
        )
        .await?;
        tx.commit().await?;
        call.stop.cancel();
    }
    Ok(Json(json!({"ok":true})))
}

#[cfg(test)]
#[path = "tests/calls/mod.rs"]
mod tests;
