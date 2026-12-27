//! One Universal reverse socket per account. A replacement cancels the previous
//! reader and its outstanding requests. Never replay a command on reconnect.
use super::*;
use axum::{
    Router,
    body::Body,
    extract::{Path, Request, State},
    http::{StatusCode, header},
    response::Response,
    routing::get,
};
use base64::{Engine, engine::general_purpose::STANDARD};
use futures_util::{SinkExt, StreamExt};
use hyper_util::rt::TokioIo;
use serde_json::json;
use std::{
    collections::HashMap,
    sync::{LazyLock, Mutex},
};
use tokio::sync::{mpsc, oneshot};
use tokio_tungstenite::{
    WebSocketStream,
    tungstenite::{
        Message,
        handshake::derive_accept_key,
        protocol::{Role, WebSocketConfig},
    },
};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

pub(super) const MAX_FRAME_BYTES:usize=4*1024*1024;

pub(crate) fn routes() -> Router<AppState> {
    Router::new().route("/ws/onebot/{platform}/{user_id}", get(upgrade))
}

async fn authenticate(
    tx: &mut Tx<'_>,
    key: &Encryption,
    platform: &str,
    user: &str,
    digest: &[u8; 32],
) -> Option<Binding> {
    let accounts = external_ingress::lock_one_bot_accounts(tx, platform).await.ok()?;
    let settings = messenger_values_many_in(tx, &accounts, "one_bot", &["user_id", "token"])
        .await
        .ok()?;
    let mut matched = None;
    for (connection_id, service_id, agent_id) in accounts {
        let scope = Scope {
            connection_id,
            service_id,
            agent_id,
            protocol: "one_bot",
        };
        if let Some(values) = settings.get(&connection_id)
            && let Some(binding) = account_binding(scope, platform, values, key)
            && binding.user == user
            && bool::from(binding.token_digest.ct_eq(digest))
        {
            if matched.is_some() {
                return None;
            }
            matched = Some(binding);
        }
    }
    matched
}

async fn upgrade(
    State(state): State<AppState>,
    Path((platform, user)): Path<(String, String)>,
    mut request: Request,
) -> Result<Response, StatusCode> {
    let headers = request.headers();
    let value = |name: &str| headers.get(name).and_then(|v| v.to_str().ok());
    let deny = StatusCode::FORBIDDEN;
    if value("x-self-id").is_some_and(|s| s != user)
        || value("x-client-role").is_some_and(|s| !s.eq_ignore_ascii_case("universal"))
        || headers.get_all(header::AUTHORIZATION).iter().count() != 1
    {
        return Err(deny);
    }
    let (scheme, token) = value("authorization")
        .and_then(|v| v.split_once(' '))
        .ok_or(deny)?;
    if !scheme.eq_ignore_ascii_case("bearer") || token.trim().is_empty() {
        return Err(deny);
    }
    let nonce = value("sec-websocket-key").ok_or(deny)?;
    if !value("connection").is_some_and(|v| {
        v.split(',')
            .any(|s| s.trim().eq_ignore_ascii_case("upgrade"))
    }) || !value("upgrade").is_some_and(|s| s.eq_ignore_ascii_case("websocket"))
        || value("sec-websocket-version") != Some("13")
        || !STANDARD.decode(nonce).is_ok_and(|v| v.len() == 16)
    {
        return Err(StatusCode::BAD_REQUEST);
    }
    let mut tx = state.pool.begin().await.map_err(|_| deny)?;
    let account = authenticate(
        &mut tx,
        state.encryption.as_deref().ok_or(deny)?,
        &platform,
        &user,
        &Sha256::digest(token.as_bytes()).into(),
    )
    .await
    .ok_or(deny)?;
    tx.commit().await.map_err(|_| deny)?;
    let response = Response::builder()
        .status(StatusCode::SWITCHING_PROTOCOLS)
        .header(header::CONNECTION, "Upgrade")
        .header(header::UPGRADE, "websocket")
        .header(
            header::SEC_WEBSOCKET_ACCEPT,
            derive_accept_key(nonce.as_bytes()),
        )
        .body(Body::empty())
        .map_err(|_| deny)?;
    let pending = hyper::upgrade::on(&mut request);
    tokio::spawn(async move {
        let stream = tokio::select! {
            _ = state.shutdown.cancelled() => return,
            result = crate::core::settings::remote_control(10, pending) => match result {
                Ok(Ok(stream)) => stream,
                _ => return,
            },
        };
        let limits = WebSocketConfig::default()
            .max_message_size(Some(MAX_FRAME_BYTES))
            .max_frame_size(Some(MAX_FRAME_BYTES));
        let socket =
            WebSocketStream::from_raw_socket(TokioIo::new(stream), Role::Server, Some(limits))
                .await;
        serve(state, account, socket).await;
    });
    Ok(response)
}

struct Command {
    action: &'static str,
    params: Value,
    answer: oneshot::Sender<Value>,
}
#[derive(Clone)]
pub(super) struct Transport {
    id: Uuid,
    proof: [u8; 32],
    sender: mpsc::Sender<Command>,
    stop: CancellationToken,
}
static HUB: LazyLock<Mutex<HashMap<i32, Transport>>> = LazyLock::new(Default::default);

impl Transport {
    pub(super) fn active(&self)->bool {
        !self.stop.is_cancelled()
    }

    pub(super) async fn open(_: &AppState, account: &Binding) -> Option<Self> {
        let current = HUB.lock().ok()?.get(&account.scope.connection_id)?.clone();
        (current.proof == messages::signature(account) && !current.stop.is_cancelled())
            .then_some(current)
    }
    pub(super) async fn call(&self, action: &'static str, group: Option<&str>) -> Option<Value> {
        self.request(
            action,
            group.map_or_else(|| json!({}), |id| json!({"group_id":id})),
        )
        .await
    }
    pub(super) async fn request(&self, action: &'static str, params: Value) -> Option<Value> {
        // Dropping the receiver also invalidates a command still queued
        // behind another request. A late echo never triggers another send.
        crate::core::settings::remote_control(5, self.exchange(action, params))
            .await.ok()?
    }

    async fn exchange(&self, action: &'static str, params: Value) -> Option<Value> {
        let (answer, rx) = oneshot::channel();
        tokio::select! {
            biased;
            _ = self.stop.cancelled() => return None,
            result = self.sender.send(Command { action, params, answer }) => result.ok()?,
        }
        tokio::select! {
            biased;
            _=self.stop.cancelled()=>None,
            result=rx=>result.ok(),
        }
    }
}

#[tokio::test]
async fn missing_echo_releases_the_caller_and_rejects_late_answers() {
    let (sender, mut commands) = mpsc::channel(1);
    let transport = Transport {
        id: Uuid::new_v4(),
        proof: [0; 32],
        stop: CancellationToken::new(),
        sender,
    };
    let result = crate::core::settings::TEST_CONTROL_TIMEOUT.scope(
        Some(Duration::from_millis(20)), transport.call("get_login_info", None),
    ).await;
    assert!(result.is_none());
    let pending = commands.try_recv().unwrap();
    assert!(pending.answer.send(json!({"user_id":42})).is_err());
    assert!(commands.try_recv().is_err());
}

pub(super) fn parse_reply(mut reply: Value, echo: &str) -> Option<Value> {
    if reply["echo"] != echo
        || reply["status"] != "ok"
        || !(reply["retcode"] == 0 || reply["retcode"] == "0")
    {
        return None;
    }
    reply.get_mut("data").map(Value::take)
}

pub(super) async fn current(tx: &mut Tx<'_>, key: &Encryption, account: &Binding) -> Option<()> {
    let live = authenticate(
        tx,
        key,
        &account.platform,
        &account.user,
        &account.token_digest,
    )
    .await?;
    (live.scope.connection_id == account.scope.connection_id
        && messages::signature(&live) == messages::signature(account))
    .then_some(())
}

type Socket = WebSocketStream<TokioIo<hyper::upgrade::Upgraded>>;

async fn serve(state: AppState, account: Binding, socket: Socket) {
    let (sender, commands) = mpsc::channel(32);
    let id = Uuid::new_v4();
    let stop = state.shutdown.child_token();
    let transport = Transport {
        id,
        stop: stop.clone(),
        proof: messages::signature(&account),
        sender,
    };
    let connection = account.scope.connection_id;
    if let Some(previous) = HUB.lock().unwrap().insert(connection, transport) {
        previous.stop.cancel()
    }
    tokio::select! {
        biased;
        _=stop.cancelled()=>{},
        _=listen(&state,&account,socket,commands)=>{},
    }
    stop.cancel();
    let mut hub = HUB.lock().unwrap();
    if hub.get(&connection).is_some_and(|t| t.id == id) {
        hub.remove(&connection);
    }
}

async fn listen(
    state: &AppState,
    account: &Binding,
    mut socket: Socket,
    mut commands: mpsc::Receiver<Command>,
) -> Option<()> {
    let mut pending: Option<(String, oneshot::Sender<Value>)> = None;
    let key = state.encryption.as_deref()?;
    let mut refresh = crate::app::signals::LISTENERS.clock(Duration::from_secs(30));
    loop {
        if pending.as_ref().is_some_and(|(_, reply)| reply.is_closed()) {
            pending = None
        }
        tokio::select! {
            _=refresh.tick()=>{
                let mut tx=state.pool.begin().await.ok()?;
                current(&mut tx,key,account).await?;
                tx.commit().await.ok()?;
                refresh.scanned(false);
            }
            _=async{if let Some((_,tx))=&mut pending{tx.closed().await}},if pending.is_some()=>{pending=None;}
            command=commands.recv(),if pending.is_none()=>{
                let command=command?;
                let mut tx=state.pool.begin().await.ok()?;
                current(&mut tx,key,account).await?;
                tx.commit().await.ok()?;
                if command.answer.is_closed(){continue}
                let echo=Uuid::new_v4().simple().to_string();
                let payload=json!({"action":command.action,"params":command.params,"echo":echo});
                crate::core::settings::remote_control(5, socket.send(Message::Text(payload.to_string().into())))
                    .await.ok()?.ok()?;
                pending=Some((echo,command.answer));
            }
            frame=socket.next()=>{
                let frame=frame?.ok()?;
                if matches!(frame,Message::Close(_)){return None}
                if matches!(frame,Message::Ping(_)){
                    crate::core::settings::remote_control(5, socket.flush()).await.ok()?.ok()?;
                    continue
                }
                let Message::Text(text)=frame else{continue};
                let Ok(event)=serde_json::from_str::<Value>(&text) else{continue};
                if event.get("post_type").is_some(){
                    messages::receive(state,account,event).await?;
                } else if pending.as_ref().is_some_and(|(echo,_)|event["echo"]==*echo){
                    let (echo,answer)=pending.take()?;
                    if let Some(data)=parse_reply(event,&echo){let _=answer.send(data);}
                }
            }
        }
    }
}
