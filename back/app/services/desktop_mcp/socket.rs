//! Outbound-only Desktop connection. One grant, one socket, no input replay.
use crate::core::authorize::ActorGrants as _;
use super::*;
use crate::core::user::Actor;
use axum::{extract::Request, http::header};
use chrono::{DateTime, Utc};
use futures_util::{SinkExt, StreamExt};
use hyper_util::rt::TokioIo;
use tokio::time::{Duration, Instant};
use tokio_tungstenite::{
    WebSocketStream,
    tungstenite::{
        Message, handshake::server::create_response, protocol::{Role, WebSocketConfig},
    },
};

type Socket = WebSocketStream<TokioIo<hyper::upgrade::Upgraded>>;
const HEARTBEAT: Duration = Duration::from_secs(5);

/// Chat owns the tab identity and its authorization for the entire socket.
pub(crate) trait Control: serde::de::DeserializeOwned + Send + Sync + 'static {
    fn bind(&self, state: &AppState, actor: &Actor, headers: &HeaderMap, relay: Uuid)
        -> impl Future<Output = Result<String, ApiError>> + Send;
    fn renew(&self, state: &AppState, actor: &Actor)
        -> impl Future<Output = Result<(), ApiError>> + Send;
    fn release(&self, state: &AppState, actor: &Actor)
        -> impl Future<Output = Result<(), ApiError>> + Send;
}

pub(crate) trait Observation: Default + Send + Sync + 'static {
    fn receive(&mut self, state: &AppState, actor: &Actor, data: Value)
        -> impl Future<Output = Result<Option<Value>, ApiError>> + Send;
    fn next(&self, state: &AppState, actor: &Actor)
        -> impl Future<Output = Result<Option<Value>, ApiError>> + Send;
    fn renew(&self, state: &AppState, actor: &Actor)
        -> impl Future<Output = Result<(), ApiError>> + Send;
    fn release(&self, state: &AppState)
        -> impl Future<Output = Result<(), ApiError>> + Send;
}

pub(crate) fn desktop_socket<C: Control, O: Observation>() -> Router<AppState> {
    Router::new().route("/ws/desktop-vnc", axum::routing::get(upgrade::<C, O>))
}

async fn upgrade<C: Control, O: Observation>(
    State(state): State<AppState>, request: Request,
) -> Result<Response, ApiError> {
    // Desktop's main process sends no browser origin, cookies or URL credentials.
    if request.headers().contains_key(header::ORIGIN) || request.uri().query().is_some() {
        return Err(forbidden());
    }
    let mut request = request.map(|_| ());
    let response = create_response(&request).map_err(|_| bad("Invalid WebSocket upgrade"))?;
    let upgrade = hyper::upgrade::on(&mut request);
    tokio::spawn(async move {
        let stream = tokio::select! {
            _ = state.shutdown.cancelled() => return,
            result = upgrade => match result { Ok(stream) => stream, Err(_) => return },
        };
        let config = WebSocketConfig::default().max_message_size(None)
            .max_frame_size(Some(crate::core::allocation_capacity())).write_buffer_size(0);
        let mut ws = WebSocketStream::from_raw_socket(TokioIo::new(stream), Role::Server, Some(config)).await;
        if let Err(error) = session::<C, O>(&state, &mut ws).await {
            let _ = send(&state, &mut ws, json!({"error":error.status().as_u16()})).await;
        }
        tokio::select! {
            _ = state.shutdown.cancelled() => {},
            _ = ws.close(None) => {},
        }
    });
    Ok(response.map(|_| Body::empty()))
}

#[derive(Deserialize)]
struct Hello<C> {
    relay: Uuid,
    token: String,
    access: String,
    control: Option<C>,
    #[serde(default)]
    cancellation: bool,
}

async fn send(state: &AppState, ws: &mut Socket, data: Value) -> Result<(), ApiError> {
    tokio::select! {
        _ = state.shutdown.cancelled() => Err(forbidden()),
        result = ws.send(Message::Text(data.to_string().into())) => result.map_err(|_| forbidden()),
    }
}

async fn session<C: Control, O: Observation>(state: &AppState, ws: &mut Socket) -> Result<(), ApiError> {
    let text = tokio::select! {
        _ = state.shutdown.cancelled() => return Ok(()),
        message = ws.next() => match message {
            Some(Ok(Message::Text(text))) => text,
            _ => return Err(forbidden()),
        },
    };
    let hello: Hello<C> = serde_json::from_str(&text).map_err(|_| forbidden())?;
    let mut headers = HeaderMap::new();
    headers.insert(DESKTOP, hello.token.parse().map_err(|_| forbidden())?);
    let digest = credential(&headers, DESKTOP)?;
    let actor = Actor::authenticate(state, &headers, &hello.access).await?;
    let Json(service) = register::register_device(state, &actor, &headers,
        register::Registration { relay: hello.relay, label: "vnc".into() }).await?;
    let owner = match &hello.control {
        Some(control) => Some(control.bind(state, &actor, &headers, hello.relay).await?),
        None => None,
    };
    let mut seen = None;
    let mut observation = O::default();
    let result = async {
        send(state, ws, json!({"service_id":service["service_id"],"owner":owner})).await?;
        serve(state, ws, &hello, &actor, &digest, &mut seen, &mut observation).await
    }.await;
    let released = if let Some(control) = &hello.control {
        control.release(state, &actor).await
    } else {
        observation.release(state).await
    };
    if let Some(seen) = seen {
        // A delayed disconnect must never take a newer grant offline.
        let mut tx = state.pool.begin().await?;
        let removed = sqlx::query("WITH stopped AS (UPDATE desktop_mcp_relays SET last_seen_at=NULL
            WHERE id=$1 AND desktop_digest=$2 AND last_seen_at=$3 RETURNING id)
            DELETE FROM desktop_mcp_requests WHERE relay_id IN (SELECT id FROM stopped)
            AND response_ciphertext IS NULL")
            .bind(hello.relay).bind(digest).bind(seen).execute(&mut *tx).await?;
        if removed.rows_affected() != 0 {
            queue::changed(&mut tx).await?;
        }
        tx.commit().await?;
    }
    result.and(released)
}

async fn serve<C: Control, O: Observation>(
    state: &AppState, ws: &mut Socket, hello: &Hello<C>, actor: &Actor, digest: &str,
    seen: &mut Option<DateTime<Utc>>, observation: &mut O,
) -> Result<(), ApiError> {
    let mut heartbeat = tokio::time::interval(HEARTBEAT);
    heartbeat.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let mut delivery = crate::app::signals::DESKTOP_MCP.clock(Duration::from_millis(250));
    let mut alive = Instant::now();
    let mut ready = false;
    let mut pending: Option<Uuid> = None;
    loop {
        tokio::select! {
            _ = state.shutdown.cancelled() => return Ok(()),
            _ = heartbeat.tick() => {
                if alive.elapsed() > Duration::from_secs(12) { return Err(forbidden()); }
                if let Some(control) = &hello.control {
                    control.renew(state, actor).await?;
                } else {
                    observation.renew(state, actor).await?;
                }
                let mut tx = state.pool.begin().await?;
                actor.lock_grant(&mut tx, &HeaderMap::new(), &["SERVICE_EDIT"]).await?;
                if ready {
                    let first = seen.is_none();
                    *seen = Some(sqlx::query_scalar("UPDATE desktop_mcp_relays SET last_seen_at=clock_timestamp()
                        WHERE id=$1 AND desktop_digest=$2 AND ($3::timestamptz IS NULL OR last_seen_at=$3)
                        RETURNING last_seen_at")
                        .bind(hello.relay).bind(digest).bind(*seen).fetch_optional(&mut *tx).await?
                        .ok_or_else(forbidden)?);
                    if first {
                        // Never deliver commands queued for an earlier local grant.
                        let removed = sqlx::query("DELETE FROM desktop_mcp_requests WHERE relay_id=$1 AND response_ciphertext IS NULL")
                            .bind(hello.relay).execute(&mut *tx).await?;
                        if removed.rows_affected() != 0 {
                            queue::changed(&mut tx).await?;
                        }
                    }
                }
                tx.commit().await?;
                send(state, ws, json!({"ping":true})).await?;
            }
            _ = delivery.tick(), if seen.is_some() => {
                if let Some(request) = pending {
                    if queue::pending(&state.pool, hello.relay, request).await? {
                        delivery.after(queue::RECONCILE);
                        continue;
                    }
                    // Cancellation and the last reply can cross on the wire.
                    // Revoke the old request before handing out a different one.
                    pending = None;
                    if hello.cancellation {
                        send(state, ws, json!({"cancel":request})).await?;
                    }
                }
                let mut tx = state.pool.begin().await?;
                sqlx::query_scalar::<_, Uuid>("SELECT id FROM desktop_mcp_relays
                    WHERE id=$1 AND desktop_digest=$2 AND last_seen_at=$3 FOR UPDATE")
                    .bind(hello.relay).bind(digest).bind(*seen).fetch_optional(&mut *tx).await?
                    .ok_or_else(forbidden)?;
                let job = queue::claim(state, &mut tx, hello.relay).await?;
                tx.commit().await?;
                if let Some(capture) = observation.next(state, actor).await? {
                    send(state, ws, capture).await?;
                    delivery.retry();
                } else {
                    delivery.after(queue::RECONCILE);
                }
                if !job.is_null() {
                    pending = Some(serde_json::from_value(job["request"].clone()).map_err(|_| forbidden())?);
                    send(state, ws, job).await?;
                }
            }
            message = ws.next() => {
                let Some(Ok(Message::Text(text))) = message else { return Ok(()) };
                let data: Value = serde_json::from_str(&text).map_err(|_| forbidden())?;
                if data == json!({"pong":true}) {
                    alive = Instant::now();
                } else if !ready && data == json!({"ready":true}) {
                    ready = true;
                    heartbeat.reset_immediately();
                } else if ready && hello.control.is_none() && data.get("action").is_some() {
                    if let Some(result) = observation.receive(state, actor, data).await? {
                        send(state, ws, result).await?;
                    }
                    delivery.retry();
                } else {
                    let reply: Completion = serde_json::from_value(data).map_err(|_| forbidden())?;
                    if pending != Some(reply.request) { continue; }
                    pending = None;
                    queue::complete(state, hello.relay, digest, reply).await?;
                    delivery.retry();
                }
            }
        }
    }
}
