//! Socket.IO transport. The application supplies resource policies and emits
//! committed notices. A client subscription or room name never grants access.

use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use axum::{
    Router,
    extract::{Request, State as HttpState},
    http::{HeaderMap, HeaderValue, Method, StatusCode, header},
    middleware::{self, Next},
    response::{IntoResponse, Response},
};
use futures_util::{StreamExt, future::BoxFuture, stream};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use socketioxide::{
    SocketIo,
    extract::{AckSender, SocketRef, State, TryData},
    handler::ConnectHandler,
};
use sqlx::{PgConnection, PgPool, postgres::PgListener};
use tokio::sync::{Notify, Semaphore};

use super::{authorize, http::AppState, user::Actor};

#[cfg(test)]
pub(crate) mod tests;

pub(crate) const CHANNEL: &str = "galaris_realtime";
const MAX_TOKEN_LENGTH: usize = 8192;
const MAX_NOTICE_BYTES: usize = 7900;
const CHECK_INTERVAL: Duration = Duration::from_secs(30);
const MAX_CONCURRENT_CHECKS: usize = 8;

pub(crate) type RoomAccess =
    for<'a> fn(&'a PgPool, &'a Actor, &'a str) -> BoxFuture<'a, Result<bool, sqlx::Error>>;
pub(crate) type EventAccess = for<'a> fn(
    &'a PgPool,
    &'a Actor,
    &'a str,
    Option<&'a str>,
    &'a Value,
) -> BoxFuture<'a, Result<Option<Value>, sqlx::Error>>;

pub(crate) struct RoomPolicy {
    pub kind: &'static str,
    pub subject: &'static str,
    pub privileges: &'static [&'static str],
    pub allow: RoomAccess,
    pub displayed_only: bool,
    pub joined_only: bool,
    pub joined_actions: &'static [&'static str],
}

pub(crate) struct EventPolicy {
    pub subject: &'static str,
    pub privileges: &'static [&'static str],
    pub allow: EventAccess,
    pub explicit_subscription: &'static [&'static str],
}

pub(crate) struct Registry {
    pub rooms: &'static [RoomPolicy],
    pub events: &'static [EventPolicy],
    pub other_subjects: &'static [&'static str],
    /// Translate a database channel subject to its public Socket.IO name
    /// before applying subscriptions and the resource's delivery policy.
    pub notification_subjects: &'static [(&'static str, &'static str)],
}

impl Registry {
    fn public_name(&self, name: &str) -> Option<String> {
        let (subject, action) = event_name(name)?;
        let (_, public) = self.notification_subjects.iter().find(|(source, _)| *source == subject)?;
        Some(format!("{public}.{action}"))
    }

    fn room<'n>(&self, name: &'n str) -> Option<(&RoomPolicy, &'n str)> {
        let (kind, resource) = name.split_once(':')?;
        if resource.is_empty() || resource.len() > 512 || resource.contains('\0') {
            return None;
        }
        Some((self.rooms.iter().find(|room| room.kind == kind)?, resource))
    }

    fn event(&self, subject: &str) -> Option<&EventPolicy> {
        self.events.iter().find(|event| event.subject == subject)
    }

    pub(crate) fn subscriptions(&self, raw: &Value) -> Option<BTreeSet<String>> {
        let names = raw.as_array()?;
        if names.len() > 128 {
            return None;
        }
        names
            .iter()
            .map(|name| {
                let name = name.as_str()?;
                let (subject, _) = event_name(name)?;
                (self.event(subject).is_some()
                    || self.rooms.iter().any(|room| room.subject == subject)
                    || self.other_subjects.contains(&subject))
                .then(|| name.to_owned())
            })
            .collect()
    }
}

fn event_name(name: &str) -> Option<(&str, &str)> {
    let (subject, action) = name.split_once('.')?;
    (name.len() <= 128
        && action.bytes().any(|c| c.is_ascii_alphanumeric())
        && action
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || c == b'_'))
    .then_some((subject, action))
}

#[derive(Clone)]
struct Context {
    app: AppState,
    registry: &'static Registry,
    ready: Arc<AtomicBool>,
    wakeups: Vec<Wakeup>,
}

/// Internal change signals share the listener connection. Dedicated channels
/// and reserved realtime notices both bypass client delivery.
#[derive(Clone)]
pub(crate) enum Wakeup {
    // None marks a successful LISTEN, including after a disconnection.
    Channel(&'static str, Arc<dyn Fn(Option<&str>) + Send + Sync>),
    Notice(&'static str, Arc<Notify>),
    // An observer cannot consume a client invalidation. None means resync.
    Observer(fn(Option<(&str, &Value)>), fn(bool)),
}

struct Session {
    token: String,
    user_id: i32,
    room_checks: Semaphore,
    view: Mutex<View>,
}

#[derive(Default)]
struct View {
    subscriptions: Option<BTreeSet<String>>,
    display: Option<String>,
    display_revision: u64,
    rooms: BTreeSet<String>,
    joining: BTreeMap<String, u64>,
    join_revision: u64,
}

impl View {
    fn subscribed(&self, event: &str, explicit: bool) -> bool {
        self.subscriptions
            .as_ref()
            .map_or(!explicit, |subscriptions| subscriptions.contains(event))
    }

    fn accepts(&self, notice: &Notice<'_>, explicit: bool, joined: bool, displayed: bool) -> bool {
        self.subscribed(&notice.name, explicit)
            && (!displayed || self.display.as_deref() == notice.room.as_deref())
            && (!joined
                || notice
                    .room
                    .as_deref()
                    .is_some_and(|room| self.rooms.contains(room)))
    }
}

#[derive(Serialize, Deserialize)]
struct Notice<'a> {
    name: std::borrow::Cow<'a, str>,
    room: Option<std::borrow::Cow<'a, str>>,
    data: Value,
}

/// PostgreSQL queues the notice until commit. Rollbacks and retried reads
/// cannot advertise an uncommitted resource. Keep sensitive data out of this
/// channel, which carries only internal journal invalidations.
/// A long projection belongs in the event policy, loaded from its authorized
/// resource reference after commit. Oversized notices are rejected, not lost.
pub(crate) async fn notify(
    db: &mut PgConnection,
    name: &str,
    room: Option<&str>,
    data: Value,
) -> Result<(), sqlx::Error> {
    let payload = serde_json::to_string(&Notice {
        name: name.into(),
        room: room.map(Into::into),
        data,
    })
    .map_err(|error| sqlx::Error::Encode(Box::new(error)))?;
    if payload.len() > MAX_NOTICE_BYTES {
        return Err(sqlx::Error::Encode(Box::new(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "Realtime notice exceeds the relay limit. Publish a resource reference instead.",
        ))));
    }
    sqlx::query("SELECT pg_catalog.pg_notify($1,$2)")
        .bind(CHANNEL)
        .bind(payload)
        .execute(db)
        .await?;
    Ok(())
}

#[cfg(test)]
pub(crate) fn attach(
    app: Router,
    state: AppState,
    app_host: &str,
    registry: &'static Registry,
) -> (Router, SocketIo) {
    attach_with_wakeups(app, state, app_host, registry, vec![])
}

pub(crate) fn attach_with_wakeups(
    app: Router,
    state: AppState,
    app_host: &str,
    registry: &'static Registry,
    wakeups: Vec<Wakeup>,
) -> (Router, SocketIo) {
    let origin = HeaderValue::from_str(app_host.trim().trim_end_matches('/')).ok();
    let context = Context {
        app: state,
        registry,
        ready: Arc::new(AtomicBool::new(false)),
        wakeups,
    };
    let (layer, io) = SocketIo::builder()
        .max_payload(32 * 1024)
        .ws_max_message_size(32 * 1024)
        .ws_max_frame_size(32 * 1024)
        .max_buffer_size(64)
        .with_state(context.clone())
        .build_layer();
    io.ns("/", connected.with(handshake));
    tokio::spawn(monitor(io.clone(), context.clone()));
    tokio::spawn(listen(io.clone(), context));
    (
        app.layer(layer)
            .layer(middleware::from_fn_with_state(origin, guard_origin)),
        io,
    )
}

async fn guard_origin(
    HttpState(allowed): HttpState<Option<HeaderValue>>,
    request: Request,
    next: Next,
) -> Response {
    let path = request.uri().path();
    if !(path == "/socket.io" || path.starts_with("/socket.io/")) {
        return next.run(request).await;
    }
    let mut origins = request.headers().get_all(header::ORIGIN).iter();
    let origin = origins.next().cloned();
    if origins.next().is_some() || origin.is_some() && origin != allowed {
        return StatusCode::BAD_REQUEST.into_response();
    }
    let preflight = request.method() == Method::OPTIONS;
    let mut response = if preflight {
        // Engine.IO's Rust service understands GET and POST, not the browser's
        // preflight for polling. Use the same origin gate as the actual request.
        let mut response = (StatusCode::OK, "OK").into_response();
        let headers = response.headers_mut();
        headers.insert(
            header::ACCESS_CONTROL_ALLOW_METHODS,
            HeaderValue::from_static("OPTIONS, GET, POST"),
        );
        if origin.is_some()
            && let Some(requested) = request
                .headers()
                .get(header::ACCESS_CONTROL_REQUEST_HEADERS)
        {
            headers.insert(header::ACCESS_CONTROL_ALLOW_HEADERS, requested.clone());
        }
        headers.append(
            header::VARY,
            HeaderValue::from_static("Access-Control-Request-Headers"),
        );
        response
    } else {
        next.run(request).await
    };
    if let Some(origin) = origin {
        let headers = response.headers_mut();
        headers.insert(header::ACCESS_CONTROL_ALLOW_ORIGIN, origin);
        headers.insert(
            header::ACCESS_CONTROL_ALLOW_CREDENTIALS,
            HeaderValue::from_static("true"),
        );
        headers.append(header::VARY, HeaderValue::from_static("Origin"));
    }
    response
}

async fn handshake(
    socket: SocketRef,
    State(context): State<Context>,
    TryData(data): TryData<Value>,
) -> Result<(), &'static str> {
    let auth = data.map_err(|_| "Connection refused")?;
    let token = auth
        .get("token")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|token| !token.is_empty() && token.len() <= MAX_TOKEN_LENGTH)
        .ok_or("Connection refused")?;
    let subscriptions = auth
        .get("events")
        .map(|events| {
            context
                .registry
                .subscriptions(events)
                .ok_or("Connection refused")
        })
        .transpose()?;
    let actor = Actor::authenticate(&context.app, &HeaderMap::new(), token)
        .await
        .map_err(|_| "Connection refused")?;
    if !context.ready.load(Ordering::Acquire) {
        return Err("Realtime temporarily unavailable");
    }
    socket.extensions.insert(Arc::new(Session {
        token: token.to_owned(),
        user_id: actor.user.id,
        room_checks: Semaphore::new(MAX_CONCURRENT_CHECKS),
        view: Mutex::new(View {
            subscriptions,
            ..View::default()
        }),
    }));
    Ok(())
}

async fn connected(socket: SocketRef) {
    socket.on("events.subscribe", subscribe);
    socket.on("room.join", join);
    socket.on("room.leave", leave);
    socket.on("room.display", display);
    let _ = socket.emit("welcome", &json!({"message":"Welcome to this server !"}));
}

fn get_session(socket: &SocketRef) -> Option<Arc<Session>> {
    socket.extensions.get::<Arc<Session>>()
}

/// Local hint only. Protected data still goes through the authorized API.
pub(crate) fn invalidate_files(io: &SocketIo, user: i32) -> Result<(), ()> {
    let mut result = Ok(());
    for socket in io.sockets() {
        if socket.connected()
            && let Some(session) = get_session(&socket)
            && session.user_id == user
            && let Ok(view) = session.view.lock()
            && view.subscribed("file.invalidate", true)
            && socket.emit("file.invalidate", &json!({"data": {}})).is_err()
        {
            result = Err(());
        }
    }
    result
}

/// A subscription or room join is not presence. Only the authenticated
/// socket's existing, explicitly displayed room can suppress an alert.
pub(crate) fn is_displayed_by_user(io: &SocketIo, user_id: i32, room: &str) -> bool {
    io.sockets()
        .into_iter()
        .any(|socket| active_room_viewer(&socket, room) == Some(user_id))
}

pub(crate) fn displaying_users(io: &SocketIo, room: &str) -> Vec<i32> {
    io.sockets()
        .into_iter()
        .filter_map(|socket| active_room_viewer(&socket, room))
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect()
}

fn active_room_viewer(socket: &SocketRef, room: &str) -> Option<i32> {
    if !socket.connected() {
        return None;
    }
    let session = get_session(socket)?;
    session
        .view
        .lock()
        .is_ok_and(|view| view.display.as_deref() == Some(room))
        .then_some(session.user_id)
}

async fn authenticated(socket: &SocketRef, context: &Context, session: &Session) -> Option<Actor> {
    match Actor::authenticate(&context.app, &HeaderMap::new(), &session.token).await {
        Ok(actor) if actor.user.id == session.user_id && socket.connected() => Some(actor),
        _ => {
            let _ = socket.clone().disconnect();
            None
        }
    }
}

async fn subscribe(
    socket: SocketRef,
    State(context): State<Context>,
    TryData(data): TryData<Value>,
    ack: AckSender,
) {
    let success = (|| {
        let session = get_session(&socket)?;
        let data = data.ok()?;
        let subscriptions = context.registry.subscriptions(data.get("events")?)?;
        session.view.lock().ok()?.subscriptions = Some(subscriptions);
        Some(())
    })()
    .is_some();
    let _ = ack.send(&success);
}

async fn verify_room(socket: &SocketRef, context: &Context, session: &Session, name: &str) -> bool {
    let Some((policy, resource)) = context.registry.room(name) else {
        return false;
    };
    let Some(actor) = authenticated(socket, context, session).await else {
        return false;
    };
    let pool = &context.app.pool;
    let result = async {
        if !authorize::check_any(pool, &actor, policy.privileges).await? {
            return Ok(false);
        }
        (policy.allow)(pool, &actor, resource).await
    }
    .await;
    result.unwrap_or(false)
}

async fn join(
    socket: SocketRef,
    State(context): State<Context>,
    TryData(data): TryData<Value>,
    ack: AckSender,
) {
    let success = async {
        let session = get_session(&socket)?;
        let data = data.ok()?;
        let room = data.get("room")?.as_str()?;
        context.registry.room(room)?;
        let revision = {
            let mut view = session.view.lock().ok()?;
            view.join_revision = view.join_revision.wrapping_add(1);
            let revision = view.join_revision;
            view.joining.insert(room.to_owned(), revision);
            revision
        };
        // A browser can restore many Work rooms at once after reconnecting.
        // Bound concurrent database checks, not the set of authorized rooms.
        let _check = session.room_checks.acquire().await.ok()?;
        if !socket.connected() || session.view.lock().ok()?.joining.get(room) != Some(&revision) {
            return None;
        }
        let allowed = verify_room(&socket, &context, &session, room).await;
        let mut view = session.view.lock().ok()?;
        if view.joining.get(room) != Some(&revision) {
            return None;
        }
        view.joining.remove(room);
        if allowed && socket.connected() {
            view.rooms.insert(room.to_owned());
            Some(())
        } else {
            view.rooms.remove(room);
            None
        }
    }
    .await
    .is_some();
    let _ = ack.send(&success);
}

async fn leave(socket: SocketRef, TryData(data): TryData<Value>) {
    if let Some((session, data)) = get_session(&socket).zip(data.ok())
        && let Some(room) = data.get("room").and_then(Value::as_str)
        && let Ok(mut view) = session.view.lock()
    {
        view.rooms.remove(room);
        view.joining.remove(room);
    }
}

async fn display(
    socket: SocketRef,
    State(context): State<Context>,
    TryData(data): TryData<Value>,
    ack: AckSender,
) {
    let success = async {
        let session = get_session(&socket)?;
        let data = data.ok()?;
        let revision = {
            let mut view = session.view.lock().ok()?;
            view.display = None;
            view.display_revision = view.display_revision.wrapping_add(1);
            view.display_revision
        };
        let room = data.get("room")?;
        if room.is_null() {
            return socket.connected().then_some(());
        }
        let room = room.as_str()?;
        if !verify_room(&socket, &context, &session, room).await {
            return None;
        }
        let mut view = session.view.lock().ok()?;
        if view.display_revision == revision && socket.connected() {
            view.display = Some(room.to_owned());
            return Some(());
        }
        None
    }
    .await
    .is_some();
    let _ = ack.send(&success);
}

async fn monitor(io: SocketIo, context: Context) {
    let mut ticks = tokio::time::interval(CHECK_INTERVAL);
    ticks.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        tokio::select! {
            _ = context.app.shutdown.cancelled() => return,
            _ = ticks.tick() => {}
        }
        let context = &context;
        stream::iter(io.sockets())
            .for_each_concurrent(MAX_CONCURRENT_CHECKS, |socket| async move {
                if let Some(session) = get_session(&socket) {
                    authenticated(&socket, context, &session).await;
                }
            })
            .await;
    }
}

async fn listen(io: SocketIo, context: Context) {
    loop {
        let result = tokio::select! {
            _ = context.app.shutdown.cancelled() => return,
            result = consume(&io, &context) => result,
        };
        if result.is_err() {
            tracing::warn!("Realtime notification connection interrupted");
        }
        context.ready.store(false, Ordering::Release);
        for wakeup in &context.wakeups {
            if let Wakeup::Observer(_, connected) = wakeup {
                connected(false);
            }
        }
        tokio::select! {
            _ = context.app.shutdown.cancelled() => return,
            _ = tokio::time::sleep(Duration::from_secs(1)) => {},
        }
    }
}

async fn consume(io: &SocketIo, context: &Context) -> Result<(), sqlx::Error> {
    let mut listener = PgListener::connect_with(&context.app.pool).await?;
    listener.listen(CHANNEL).await?;
    for wakeup in &context.wakeups {
        // Catch commits between the initial read (or disconnection) and LISTEN.
        match wakeup {
            Wakeup::Channel(channel, wake) => {
                listener.listen(channel).await?;
                wake(None);
            }
            Wakeup::Notice(_, signal) => signal.notify_one(),
            Wakeup::Observer(observe, connected) => {
                connected(true);
                observe(None);
            }
        }
    }
    // Clients on the previous listener may have missed invalidations. Only
    // disconnect them once LISTEN is restored: the browser reconnects as soon
    // as /auth/me returns, and a rejected handshake stops Socket.IO's retries.
    let stale = io.sockets();
    context.ready.store(true, Ordering::Release);
    for socket in stale {
        socket.close_connection();
    }
    while let Some(published) = listener.try_recv().await? {
        if published.channel() != CHANNEL {
            for wakeup in &context.wakeups {
                if let Wakeup::Channel(channel, wake) = wakeup
                    && published.channel() == *channel
                {
                    wake(Some(published.payload()));
                }
            }
            continue;
        }
        if published.payload().len() <= MAX_NOTICE_BYTES
            && let Ok(notice) = serde_json::from_str(published.payload())
        {
            deliver(io, context, notice).await;
        }
    }
    Ok(())
}

async fn deliver(io: &SocketIo, context: &Context, mut notice: Notice<'_>) {
    for wakeup in &context.wakeups {
        if let Wakeup::Observer(observe, _) = wakeup {
            observe(Some((&notice.name, &notice.data)));
        }
        if let Wakeup::Notice(name, signal) = wakeup
            && notice.name == *name
        {
            signal.notify_one();
            return;
        }
    }
    // Payload-free, roomless notices are private worker signals. Even when
    // the subject also has a browser policy, no client needs reauthentication.
    if notice.room.is_none() && notice.data.is_null() {
        return;
    }
    if let Some(name) = context.registry.public_name(&notice.name) {
        notice.name = name.into();
    }
    let Some((subject, action)) = event_name(&notice.name) else {
        return;
    };
    let event = context.registry.event(subject);
    let room = match notice.room.as_deref() {
        Some(name) => match context.registry.room(name) {
            Some((room, resource)) if room.subject == subject => Some((room, resource)),
            _ => return,
        },
        None if event.is_some() => None,
        None => return,
    };
    let explicit = event.is_some_and(|event| event.explicit_subscription.contains(&action));
    let displayed = room.is_some_and(|(room, _)| room.displayed_only);
    let joined =
        room.is_some_and(|(room, _)| room.joined_only || room.joined_actions.contains(&action));
    let privileges = room
        .map(|(room, _)| room.privileges)
        .or_else(|| event.map(|event| event.privileges))
        .unwrap_or_default();
    let notice = &notice;
    stream::iter(io.sockets())
        .for_each_concurrent(MAX_CONCURRENT_CHECKS, |socket| async move {
            let Some(session) = get_session(&socket) else {
                return;
            };
            let accepts = |view: &View| view.accepts(notice, explicit, joined, displayed);
            if !session.view.lock().is_ok_and(|view| accepts(&view)) {
                return;
            }
            let Some(actor) = authenticated(&socket, context, &session).await else {
                return;
            };
            let pool = &context.app.pool;
            if !authorize::check_any(pool, &actor, privileges)
                .await
                .unwrap_or(false)
            {
                return;
            }
            if let Some((room, resource)) = room
                && !(room.allow)(pool, &actor, resource).await.unwrap_or(false)
            {
                return;
            }
            let data = match event {
                Some(event) => match (event.allow)(
                    pool,
                    &actor,
                    action,
                    room.map(|(_, resource)| resource),
                    &notice.data,
                )
                .await
                {
                    Ok(Some(data)) => data,
                    _ => return,
                },
                None => notice.data.clone(),
            };
            if let Ok(view) = session.view.lock()
                && accepts(&view)
                && socket.connected()
                && socket
                    .emit(notice.name.as_ref(), &json!({"data":data}))
                    .is_err()
            {
                let _ = socket.clone().disconnect();
            }
        })
        .await;
}
