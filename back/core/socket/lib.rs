//! Socket.IO browser transport. Application resource decisions belong to their owners.

mod avatar;
mod chat_calls;
mod chat_choices;
mod chat_events;
mod document_update;
mod goal_update;
mod memory_view;
mod task_events;

pub use avatar::{
    AvatarListener, ListenerStatus, MountedAvatarStream, mount_avatar_stream,
    mount_avatar_stream_with_calls,
};
pub use chat_calls::{ChatCallEvents, ChatCallNotice, ChatCallRoomAccess, ChatCallStatus};
pub use chat_events::ChatEventProjections;
pub use document_update::DocumentEventProjection;
pub use goal_update::GoalEventProjection;
pub use task_events::TaskEventProjections;

use axum::{
    Router,
    extract::{Request, State},
    http::{HeaderValue, Method, StatusCode, header},
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::any_service,
};
use galaris_database::PgPool;
use galaris_user::access::{AccessAuthenticator, AccessIdentity, AccessSurface};
use serde_json::{Value, json};
use socketioxide::{
    SocketIo,
    extract::{AckSender, SocketRef, TryData},
    handler::ConnectHandler,
};
use std::{
    collections::{HashMap, HashSet},
    future::Future,
    pin::Pin,
    sync::{Arc, Mutex, MutexGuard},
    time::Duration,
};

const PATH: &str = "/socket.io/";
const MAX_TOKEN_LENGTH: usize = 8192;
const MAX_SUBSCRIPTIONS: usize = 128;
const MAX_RESOURCE_LENGTH: usize = 512;
const WELCOME: &str = "Welcome to this server !";
const REFUSAL: &str = "Connection rejected by server";

type Subscriptions = HashSet<String>;
type PeerRef = Arc<Peer>;

pub type RoomDecision<'a> = Pin<Box<dyn Future<Output = bool> + Send + 'a>>;

/// This port is invoked only for a classified room and a freshly checked
/// session. Owning domains check both current privileges and resource access.
pub trait ResourceRooms: Send + Sync + 'static {
    fn authorize<'a>(
        &'a self,
        identity: &'a AccessIdentity,
        room_type: &'a str,
        resource_id: &'a str,
    ) -> RoomDecision<'a>;
}

/// No application resource room is installed by the first native server.
pub struct NoResourceRooms;

impl ResourceRooms for NoResourceRooms {
    fn authorize<'a>(
        &'a self,
        _identity: &'a AccessIdentity,
        _room_type: &'a str,
        _resource_id: &'a str,
    ) -> RoomDecision<'a> {
        Box::pin(async { false })
    }
}

/// Compiled composition inputs. Classification is not a permission grant.
pub struct Catalog {
    subjects: HashSet<String>,
    room_types: HashSet<String>,
}

impl Default for Catalog {
    fn default() -> Self {
        Self {
            // Same kinds as the existing browser handshake. Only registered
            // native producers can send events on this transport.
            subjects: [
                "agent_run",
                "chat",
                "document",
                "dream",
                "goal",
                "goal_settings",
                "goal_runtime",
                "llm_call",
                "memory",
                "process_run",
                "task",
                "user_avatar",
                "voice_conversation",
            ]
            .into_iter()
            .map(str::to_owned)
            .collect(),
            room_types: HashSet::new(),
        }
    }
}

impl Catalog {
    pub fn with_room(mut self, room_type: &str) -> Self {
        self.room_types.insert(room_type.to_owned());
        self
    }

    fn subscriptions(&self, raw: &Value) -> Option<Subscriptions> {
        let requested = raw.as_array()?;
        if requested.len() > MAX_SUBSCRIPTIONS {
            return None;
        }
        requested
            .iter()
            .map(|value| {
                let event = value.as_str()?;
                let (subject, action) = event.split_once('.')?;
                let mut alphanumeric = false;
                let valid = action.bytes().all(|byte| {
                    if byte.is_ascii_alphanumeric() {
                        alphanumeric = true;
                        true
                    } else {
                        byte == b'_'
                    }
                });
                (event.len() <= MAX_SUBSCRIPTIONS
                    && self.subjects.contains(subject)
                    && valid
                    && alphanumeric)
                    .then(|| event.to_owned())
            })
            .collect()
    }

    fn room<'a>(&self, raw_room: &'a str) -> Option<(&'a str, &'a str)> {
        let (kind, id) = raw_room.split_once(':')?;
        (!id.is_empty()
            && id.chars().count() <= MAX_RESOURCE_LENGTH
            && self.room_types.contains(kind))
        .then_some((kind, id))
    }
}

struct StateInner {
    catalog: Catalog,
    verifier: Arc<AccessAuthenticator>,
    pool: PgPool,
    rooms: Arc<dyn ResourceRooms>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Validity {
    Valid,
    Invalid,
    Unavailable,
}

impl StateInner {
    async fn authenticate(
        &self,
        token: &str,
    ) -> Result<Option<AccessIdentity>, galaris_database::Error> {
        let mut connection = self.pool.acquire().await?;
        self.verifier
            .authenticate_bearer(&mut connection, token, AccessSurface::Socket)
            .await
    }

    async fn validity(&self, peer: &Peer) -> Validity {
        match self.authenticate(&peer.token).await {
            Ok(Some(identity)) if identity == peer.identity => Validity::Valid,
            Ok(_) => Validity::Invalid,
            Err(_) => Validity::Unavailable,
        }
    }

    async fn room_allowed(&self, socket: &SocketRef, peer: &Peer, room: &str) -> bool {
        let Some((kind, id)) = self.catalog.room(room) else {
            return false;
        };
        match self.validity(peer).await {
            Validity::Valid => self.rooms.authorize(&peer.identity, kind, id).await,
            Validity::Invalid => {
                let _ = socket.clone().disconnect();
                false
            }
            Validity::Unavailable => false,
        }
    }
}

struct Peer {
    identity: AccessIdentity,
    token: Arc<str>,
    interests: Mutex<Interests>,
}

struct Interests {
    subscriptions: Option<Subscriptions>,
    displayed_room: Option<String>,
    display_generation: u64,
}

impl Peer {
    fn interests(&self) -> MutexGuard<'_, Interests> {
        self.interests
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn from_socket(socket: &SocketRef) -> Option<PeerRef> {
        socket.extensions.get()
    }
}

impl Interests {
    fn wants_avatar(&self, event: &str) -> bool {
        self.wants(event, false)
    }

    fn wants(&self, event: &str, legacy: bool) -> bool {
        self.subscriptions
            .as_ref()
            .map_or(legacy, |events| events.contains(event))
    }
}

/// One local Socket.IO instance. The server supervisor owns its lifetime and
/// schedules session checks. The browser never has a publisher endpoint.
#[derive(Clone)]
pub struct SocketHub {
    io: SocketIo,
    state: Arc<StateInner>,
}

impl SocketHub {
    /// Ask each connected account whether its browser family/token is still
    /// valid. A transient database failure does not authorize or send anything.
    pub async fn check_sessions(&self) {
        let mut checked = HashMap::new();
        for socket in self.io.sockets() {
            let Some(peer) = Peer::from_socket(&socket) else {
                continue;
            };
            if self.check_once(&peer, &mut checked).await == Validity::Invalid {
                let _ = socket.disconnect();
            }
        }
    }

    /// Invalidation is anonymous to all subscribed users. The `self` event
    /// is scoped to the owning account, and the payload never includes its ID.
    /// Call from User after committing an avatar change.
    pub async fn emit_avatar_changed(&self, user_id: i32) -> usize {
        self.emit_avatar_invalidation(Some(user_id)).await
    }

    async fn emit_avatar_invalidation(&self, user_id: Option<i32>) -> usize {
        let mut checked = HashMap::new();
        let mut delivered = 0;
        for socket in self.io.sockets() {
            let Some(peer) = Peer::from_socket(&socket) else {
                continue;
            };
            // After a listener reconnect, invalidate each account's own view
            // without claiming an identified account actually changed.
            let own = user_id.is_none_or(|owner| peer.identity.user_id == owner);
            {
                let interests = peer.interests();
                if !(interests.wants_avatar("user_avatar.changed")
                    || own && interests.wants_avatar("user_avatar.self"))
                {
                    continue;
                }
            }
            match self.check_once(&peer, &mut checked).await {
                Validity::Valid => {
                    // Closing a tab or removing an interest while SQL was
                    // pending must not restore delivery to that recipient.
                    let interests = peer.interests();
                    let payload = json!({"data": {}});
                    if interests.wants_avatar("user_avatar.changed")
                        && socket.emit("user_avatar.changed", &payload).is_ok()
                    {
                        delivered += 1;
                    }
                    if own
                        && interests.wants_avatar("user_avatar.self")
                        && socket.emit("user_avatar.self", &payload).is_ok()
                    {
                        delivered += 1;
                    }
                }
                Validity::Invalid => {
                    let _ = socket.disconnect();
                }
                Validity::Unavailable => {}
            }
        }
        delivered
    }

    async fn check_once(
        &self,
        peer: &Peer,
        checked: &mut HashMap<(i32, Arc<str>), Validity>,
    ) -> Validity {
        // Results are shared only within this broadcast/check, never across events.
        let key = (peer.identity.user_id, Arc::clone(&peer.token));
        if let Some(result) = checked.get(&key) {
            return *result;
        }
        let validity = self.state.validity(peer).await;
        checked.insert(key, validity);
        validity
    }

    pub fn is_room_displayed_by_user(&self, user_id: i32, room: &str) -> bool {
        self.io.sockets().iter().any(|socket| {
            Peer::from_socket(socket).is_some_and(|peer| {
                peer.identity.user_id == user_id
                    && peer.interests().displayed_room.as_deref() == Some(room)
            })
        })
    }

    pub async fn close(&self) {
        self.io.close().await;
    }
}

/// Add the same endpoint used by the shipped Socket.IO v4 browser client.
/// The real Engine.IO v4 service supports polling, direct WebSocket and upgrade.
pub fn mount(
    router: Router,
    allowed_origin: HeaderValue,
    catalog: Catalog,
    pool: PgPool,
    verifier: Arc<AccessAuthenticator>,
    rooms: Arc<dyn ResourceRooms>,
) -> (Router, SocketHub) {
    let (service, io) = SocketIo::builder()
        .req_path(PATH)
        .ping_interval(Duration::from_secs(25))
        .ping_timeout(Duration::from_secs(20))
        .max_payload(1_000_000)
        .build_svc();
    let state = Arc::new(StateInner {
        catalog,
        verifier,
        pool,
        rooms,
    });
    io.ns(
        "/",
        welcome.with({
            let state = Arc::clone(&state);
            async move |socket: SocketRef, TryData(raw): TryData<Value>| {
                authenticate_connection(&state, &socket, raw.ok()).await
            }
        }),
    );
    let route =
        any_service(service).layer(middleware::from_fn_with_state(allowed_origin, allow_origin));
    let router = router.route(PATH, route);
    (router, SocketHub { io, state })
}

async fn allow_origin(
    State(allowed): State<HeaderValue>,
    request: Request,
    next: Next,
) -> Response {
    let mut origins = request.headers().get_all(header::ORIGIN).iter();
    let origin = origins.next().cloned();
    if origins.next().is_some() || origin.is_some_and(|origin| origin != allowed) {
        return (StatusCode::BAD_REQUEST, "Not an accepted origin.").into_response();
    }
    let cors = request.headers().contains_key(header::ORIGIN);
    let preflight = request.method() == Method::OPTIONS;
    let requested = request
        .headers()
        .get(header::ACCESS_CONTROL_REQUEST_HEADERS)
        .cloned();
    let mut response = if preflight {
        "OK".into_response()
    } else {
        next.run(request).await
    };
    if cors {
        let headers = response.headers_mut();
        headers.insert(header::ACCESS_CONTROL_ALLOW_ORIGIN, allowed);
        headers.insert(
            header::ACCESS_CONTROL_ALLOW_CREDENTIALS,
            HeaderValue::from_static("true"),
        );
        headers.append(header::VARY, HeaderValue::from_static("Origin"));
        if preflight {
            headers.insert(
                header::ACCESS_CONTROL_ALLOW_METHODS,
                HeaderValue::from_static("OPTIONS, GET, POST"),
            );
            if let Some(requested) = requested {
                headers.insert(header::ACCESS_CONTROL_ALLOW_HEADERS, requested);
            }
        }
    }
    response
}

async fn authenticate_connection(
    state: &Arc<StateInner>,
    socket: &SocketRef,
    raw: Option<Value>,
) -> Result<(), &'static str> {
    let raw = raw.as_ref().and_then(Value::as_object).ok_or(REFUSAL)?;
    let token = raw
        .get("token")
        .and_then(Value::as_str)
        .map(str::trim)
        .ok_or(REFUSAL)?;
    if token.is_empty() || token.chars().count() > MAX_TOKEN_LENGTH {
        return Err(REFUSAL);
    }
    let subscriptions = raw
        .get("events")
        .map(|events| state.catalog.subscriptions(events).ok_or(REFUSAL))
        .transpose()?;
    let identity = state
        .authenticate(token)
        .await
        .map_err(|_| REFUSAL)?
        .ok_or(REFUSAL)?;
    socket.extensions.insert(Arc::new(Peer {
        identity,
        token: Arc::from(token),
        interests: Mutex::new(Interests {
            subscriptions,
            displayed_room: None,
            display_generation: 0,
        }),
    }));
    register_events(socket, state);
    Ok(())
}

async fn welcome(socket: SocketRef) {
    let _ = socket.emit("welcome", &json!({"message": WELCOME}));
}

fn register_events(socket: &SocketRef, state: &Arc<StateInner>) {
    // Install handlers before accepting the namespace, so a client may send
    // the initial subscriptions/room state immediately after its connect ACK.
    socket.on("events.subscribe", {
        let state = Arc::clone(state);
        async move |socket: SocketRef, TryData(body): TryData<Value>, ack: AckSender| {
            let valid = Peer::from_socket(&socket).zip(body.ok().and_then(|body| {
                body.get("events")
                    .and_then(|events| state.catalog.subscriptions(events))
            }));
            let accepted = if let Some((peer, events)) = valid {
                peer.interests().subscriptions = Some(events);
                true
            } else {
                false
            };
            let _ = ack.send(&accepted);
        }
    });
    socket.on("room.join", {
        let state = Arc::clone(state);
        async move |socket: SocketRef, TryData(body): TryData<Value>, ack: AckSender| {
            let body = body.ok();
            let accepted = match (
                Peer::from_socket(&socket),
                body.as_ref().and_then(room_name),
            ) {
                (Some(peer), Some(room))
                    if state.room_allowed(&socket, &peer, room).await && socket.connected() =>
                {
                    socket.join(room.to_owned());
                    true
                }
                _ => false,
            };
            let _ = ack.send(&accepted);
        }
    });
    socket.on(
        "room.leave",
        async |socket: SocketRef, TryData(body): TryData<Value>, ack: AckSender| {
            if let Some(room) = body.as_ref().ok().and_then(room_name) {
                socket.leave(room.to_owned());
            }
            let _ = ack.send(&[] as &[Value; 0]);
        },
    );
    socket.on("room.display", {
        let state = Arc::clone(state);
        async move |socket: SocketRef, TryData(body): TryData<Value>, ack: AckSender| {
            let accepted = match (Peer::from_socket(&socket), body.ok()) {
                (Some(peer), Some(body)) if body.is_object() => {
                    display_room(&state, &socket, &peer, &body).await
                }
                _ => false,
            };
            let _ = ack.send(&accepted);
        }
    });
}

fn room_name(body: &Value) -> Option<&str> {
    body.get("room")?.as_str().filter(|room| !room.is_empty())
}

async fn display_room(state: &StateInner, socket: &SocketRef, peer: &Peer, body: &Value) -> bool {
    let generation = {
        let mut interests = peer.interests();
        interests.displayed_room = None;
        interests.display_generation = interests.display_generation.wrapping_add(1);
        interests.display_generation
    };
    let raw = body.get("room");
    if raw.is_none_or(Value::is_null) {
        return socket.connected();
    }
    let Some(room) = raw.and_then(Value::as_str) else {
        return false;
    };
    if !state.room_allowed(socket, peer, room).await {
        return false;
    }
    let mut interests = peer.interests();
    if !socket.connected() || interests.display_generation != generation {
        return false;
    }
    interests.displayed_room = Some(room.to_owned());
    true
}
