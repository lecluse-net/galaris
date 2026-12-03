//! Socket delivery for transitions emitted by the local Voice supervisor.
//! Neither clients nor database notifications may publish these facts.

use galaris_authorize::role_privileges::effective_codes;
use galaris_database::{Error, PgConnection, PgPool, query};
use galaris_user::access::AccessIdentity;
use serde::Serialize;
use serde_json::json;
use std::{collections::HashMap, future::{Future, pending}, pin::Pin, time::Duration};
use tokio::{sync::{broadcast, oneshot}, task::JoinHandle, time::timeout};

use crate::{Peer, SocketHub, Validity, document_update::canonical_uuid};

const EVENT: &str = "chat.call";
const DRAIN_DEADLINE: Duration = Duration::from_secs(3);

pub(crate) struct ChatCallListener {
    stop: Option<oneshot::Sender<()>>,
    task: JoinHandle<()>,
}

impl ChatCallListener {
    /// Call after the Voice owner has stopped accepting calls and drained its jobs.
    pub(crate) async fn drain(mut self) {
        if let Some(stop) = self.stop.take() {
            let _ = stop.send(());
        }
        match timeout(DRAIN_DEADLINE, &mut self.task).await {
            Ok(Ok(())) => (),
            Ok(Err(_)) => eprintln!("Native Socket.IO call event listener stopped before draining"),
            Err(_) => {
                self.task.abort();
                let _ = (&mut self.task).await;
                eprintln!("Native Socket.IO call events did not drain before shutdown deadline");
            }
        }
    }
}

impl Drop for ChatCallListener {
    fn drop(&mut self) {
        self.task.abort();
    }
}

#[derive(Clone, Copy, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ChatCallStatus {
    Active,
    Stopping,
    Ended,
}

/// A fact from the Voice runtime, not a room or user authorization claim.
#[derive(Clone)]
pub struct ChatCallNotice {
    pub room_id: String,
    pub call_id: String,
    pub status: ChatCallStatus,
}

pub type ChatCallRoomAccess =
    for<'a> fn(
        &'a mut PgConnection,
        i32,
        &'a [String],
        &'a str,
    ) -> Pin<Box<dyn Future<Output = Result<bool, Error>> + Send + 'a>>;

/// The application supplies the existing Voice transition source and the Chat
/// room decision. The receiver is intentionally local to this process.
pub struct ChatCallEvents {
    pub notices: broadcast::Receiver<ChatCallNotice>,
    pub room_access: ChatCallRoomAccess,
}

pub(crate) async fn scope(
    pool: &PgPool,
    access: ChatCallRoomAccess,
    identity: &AccessIdentity,
    room: &str,
) -> Result<bool, Error> {
    let mut snapshot = pool.begin().await?;
    query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ READ ONLY")
        .execute(&mut *snapshot)
        .await?;
    let codes = effective_codes(&mut snapshot, identity.user_id, identity.role_id).await?;
    let allowed = codes.iter().any(|code| code == "CHAT_ACCESS")
        && access(&mut snapshot, identity.user_id, &codes, room).await?;
    snapshot.commit().await?;
    Ok(allowed)
}

impl SocketHub {
    /// Connect a bounded producer for this server instance. Dropped notices
    /// are never replayed as current call state. The browser refreshes the
    /// owner's HTTP projection on reconnect and during its usual catch-up.
    pub fn listen_chat_calls(&self, source: ChatCallEvents) -> JoinHandle<()> {
        self.spawn_chat_calls(source, pending())
    }

    pub(crate) fn listen_scoped_chat_calls(&self, source: ChatCallEvents) -> ChatCallListener {
        let (stop, signal) = oneshot::channel();
        let task = self.spawn_chat_calls(source, async move { let _ = signal.await; });
        ChatCallListener { stop: Some(stop), task }
    }

    fn spawn_chat_calls(
        &self, mut source: ChatCallEvents, stop: impl Future<Output = ()> + Send + 'static,
    ) -> JoinHandle<()> {
        let hub = self.clone();
        tokio::spawn(async move {
            tokio::pin!(stop);
            loop {
                let received = tokio::select! {
                    biased;
                    () = &mut stop => break,
                    notice = source.notices.recv() => notice,
                };
                match received {
                    Ok(notice) => hub.emit_chat_call(source.room_access, notice).await,
                    Err(broadcast::error::RecvError::Lagged(_)) => (),
                    Err(broadcast::error::RecvError::Closed) => return,
                }
            }
            // Only already admitted events are eligible. Normal per-recipient
            // authorization still applies while sockets and their pool are open.
            loop {
                match source.notices.try_recv() {
                    Ok(notice) => hub.emit_chat_call(source.room_access, notice).await,
                    Err(broadcast::error::TryRecvError::Lagged(_)) => (),
                    Err(broadcast::error::TryRecvError::Empty | broadcast::error::TryRecvError::Closed) => break,
                }
            }
        })
    }

    async fn emit_chat_call(&self, room_access: ChatCallRoomAccess, notice: ChatCallNotice) {
        if !canonical_uuid(&notice.room_id)
            || notice.call_id.is_empty()
            || notice.call_id.len() > 255
            || notice.call_id.chars().any(|ch| ch.is_control())
        {
            return;
        }
        let payload = json!({"data":{
            "room_id":notice.room_id,"call_id":notice.call_id,"status":notice.status,
        }});
        let mut valid = HashMap::new();
        let mut allowed = HashMap::new();
        for socket in self.io.sockets() {
            let Some(peer) = Peer::from_socket(&socket) else {
                continue;
            };
            // Legacy call notifications refresh the room list too. A join
            // or displayed room is neither required nor an access grant.
            if !peer.interests().wants(EVENT, true) {
                continue;
            }
            match self.check_once(&peer, &mut valid).await {
                Validity::Invalid => {
                    let _ = socket.disconnect();
                    continue;
                }
                Validity::Unavailable => continue,
                Validity::Valid => {}
            }
            let key = (peer.identity.user_id, peer.identity.role_id);
            let permitted = if let Some(permitted) = allowed.get(&key) {
                *permitted
            } else {
                let permitted = scope(
                    &self.state.pool,
                    room_access,
                    &peer.identity,
                    &notice.room_id,
                )
                .await
                .unwrap_or(false);
                allowed.insert(key, permitted);
                permitted
            };
            let interests = peer.interests();
            if permitted && socket.connected() && interests.wants(EVENT, true) {
                let _ = socket.emit(EVENT, &payload);
            }
        }
    }
}
