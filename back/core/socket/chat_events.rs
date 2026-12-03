//! Socket.IO delivery of committed Chat wakeups. The application owns the ACL.

use galaris_authorize::role_privileges::effective_codes;
use galaris_database::{Error, PgConnection, PgPool, query};
use galaris_user::access::AccessIdentity;
use serde_json::json;
use socketioxide::extract::SocketRef;
use std::{collections::HashMap, future::Future, pin::Pin};

use crate::{
    ChatCallRoomAccess, Peer, ResourceRooms, RoomDecision, SocketHub, Validity, chat_calls,
    document_update::canonical_uuid,
};

pub(crate) const CHANNEL: &str = "galaris_chat_commit";
pub(crate) const ROOM: &str = "ChatRoom";
const MESSAGE: &str = "chat.message";
const PERSONAL: &str = "chat.personal_message";
const ACTIVITY: &str = "chat.activity";
const DEEP: &str = "chat.deep";

type Projection<'a, T> = Pin<Box<dyn Future<Output = Result<T, Error>> + Send + 'a>>;

#[derive(Clone, Copy)]
pub struct ChatEventProjections {
    /// True for the personal view, false for delegated management, None for denial.
    pub room_access: for<'a> fn(
        &'a mut PgConnection,
        i32,
        &'a [String],
        &'a str,
    ) -> Projection<'a, Option<bool>>,
    /// Current proof of the notified journal ID and its round/phase.
    pub round_message:
        for<'a> fn(&'a mut PgConnection, &'a str, &'a str, &'a str, bool) -> Projection<'a, bool>,
    pub choice_message: Option<crate::chat_choices::ChatChoiceEventProjection>,
    /// Validate a Deep submission and its exact input, output or state wakeup.
    pub deep_commit: Option<
        for<'a> fn(
            &'a mut PgConnection,
            &'a str,
            &'a str,
            &'a str,
            &'a str,
        ) -> Projection<'a, bool>,
    >,
}

pub(crate) struct ChatRooms {
    pub pool: PgPool,
    pub projects: Option<ChatEventProjections>,
    pub call_access: Option<ChatCallRoomAccess>,
}

impl ResourceRooms for ChatRooms {
    fn authorize<'a>(
        &'a self,
        identity: &'a AccessIdentity,
        room_type: &'a str,
        resource_id: &'a str,
    ) -> RoomDecision<'a> {
        Box::pin(async move {
            if room_type != ROOM || !canonical_uuid(resource_id) {
                return false;
            }
            if let Some(access) = self.call_access
                && chat_calls::scope(&self.pool, access, identity, resource_id)
                    .await
                    .unwrap_or(false)
            {
                return true;
            }
            if let Some(projects) = self.projects {
                return scope(&self.pool, projects, identity, resource_id, None)
                    .await
                    .is_ok_and(|scope| scope.is_some());
            }
            false
        })
    }
}

#[derive(Clone, Copy)]
pub(crate) struct Commit<'a> {
    room: &'a str,
    round: &'a str,
    message: &'a str,
    published: bool,
}

#[derive(Clone, Copy)]
pub(crate) struct DeepCommit<'a> {
    room: &'a str,
    submission: &'a str,
    message: &'a str,
    phase: &'a str,
}

fn commit(payload: &str) -> Option<Wakeup<'_>> {
    let mut fields = payload.split(':');
    let phase = fields.next()?;
    let room = fields.next().filter(|id| canonical_uuid(id))?;
    let receipt = fields.next().filter(|id| canonical_uuid(id))?;
    let message = fields.next().filter(|id| canonical_uuid(id))?;
    if fields.next().is_some() {
        return None;
    }
    match phase {
        "input" | "output" => Some(Wakeup::Round(Commit {
            room,
            round: receipt,
            message,
            published: phase == "output",
        })),
        "deep-input" | "deep-output" | "deep-state" => Some(Wakeup::Deep(DeepCommit {
            room,
            submission: receipt,
            message,
            phase,
        })),
        _ => None,
    }
}

#[derive(Clone, Copy)]
pub(crate) enum Wakeup<'a> {
    Round(Commit<'a>),
    Choice(crate::chat_choices::Commit<'a>),
    Deep(DeepCommit<'a>),
}

impl<'a> Wakeup<'a> {
    fn room(self) -> &'a str {
        match self {
            Self::Round(event) => event.room,
            Self::Choice(event) => event.room,
            Self::Deep(event) => event.room,
        }
    }

    fn round(self) -> Option<&'a str> {
        match self {
            Self::Round(event) => Some(event.round),
            Self::Choice(_) | Self::Deep(_) => None,
        }
    }
}

#[derive(Clone)]
struct Audience {
    personal: bool,
    choice_prompt: Option<String>,
}

async fn scope(
    pool: &PgPool,
    projects: ChatEventProjections,
    identity: &AccessIdentity,
    room: &str,
    event: Option<Wakeup<'_>>,
) -> Result<Option<Audience>, Error> {
    let mut snapshot = pool.begin().await?;
    query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ READ ONLY")
        .execute(&mut *snapshot)
        .await?;
    let codes = effective_codes(&mut snapshot, identity.user_id, identity.role_id).await?;
    let Some(personal) =
        (projects.room_access)(&mut snapshot, identity.user_id, &codes, room).await?
    else {
        return Ok(None);
    };
    let mut choice_prompt = None;
    match event {
        Some(Wakeup::Round(event)) => {
            if !(projects.round_message)(
                &mut snapshot,
                room,
                event.round,
                event.message,
                event.published,
            )
            .await?
            {
                return Ok(None);
            }
        }
        Some(Wakeup::Choice(event)) => {
            let Some(project) = projects.choice_message else {
                return Ok(None);
            };
            choice_prompt = project(
                &mut snapshot,
                room,
                event.choice,
                event.message,
                event.answered,
            )
            .await?;
            if choice_prompt.is_none() {
                return Ok(None);
            }
        }
        Some(Wakeup::Deep(event)) => {
            let Some(project) = projects.deep_commit else {
                return Ok(None);
            };
            if !project(
                &mut snapshot,
                room,
                event.submission,
                event.message,
                event.phase,
            )
            .await?
            {
                return Ok(None);
            }
        }
        None => {}
    }
    snapshot.commit().await?;
    Ok(Some(Audience {
        personal,
        choice_prompt,
    }))
}

fn joined(socket: &SocketRef, room: &str) -> bool {
    socket.rooms().iter().any(|name| &**name == room)
}

impl SocketHub {
    pub(crate) async fn emit_chat_commit(
        &self,
        projects: ChatEventProjections,
        payload: Option<String>,
    ) {
        // LISTEN reconnect has no identified event to replay. Timelines
        // still read the durable journal, and a Socket reconnect refetches.
        let Some(event) = payload.as_deref().and_then(commit) else {
            return;
        };
        self.emit_chat_wakeup(projects, event).await;
    }

    pub(crate) async fn emit_chat_wakeup(&self, projects: ChatEventProjections, event: Wakeup<'_>) {
        let room_id = event.room();
        let round = event.round();
        let deep = matches!(event, Wakeup::Deep(_));
        let carries_message = !matches!(
            event,
            Wakeup::Deep(DeepCommit {
                phase: "deep-state",
                ..
            })
        );
        let room = format!("{ROOM}:{room_id}");
        let mut valid = HashMap::new();
        let mut projected: HashMap<_, Option<Audience>> = HashMap::new();
        for socket in self.io.sockets() {
            let Some(peer) = Peer::from_socket(&socket) else {
                continue;
            };
            {
                let interests = peer.interests();
                if !(carries_message
                    && (interests.wants(PERSONAL, false) || interests.wants(MESSAGE, true))
                    || deep && interests.wants(DEEP, true)
                    || round.is_some() && interests.wants(ACTIVITY, true) && joined(&socket, &room))
                {
                    continue;
                }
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
            let allowed = if let Some(allowed) = projected.get(&key) {
                allowed.clone()
            } else {
                let allowed = scope(
                    &self.state.pool,
                    projects,
                    &peer.identity,
                    room_id,
                    Some(event),
                )
                .await
                .ok()
                .flatten();
                projected.insert(key, allowed.clone());
                allowed
            };
            let Some(Audience {
                personal,
                choice_prompt,
            }) = allowed
            else {
                continue;
            };
            let interests = peer.interests();
            if !socket.connected() {
                continue;
            }
            let emit_message = |id: &str, is_new: bool| {
                let payload = json!({"data": {
                    "room_id": room_id, "message_id": id,
                    "is_new": is_new, "personal_room": personal,
                }});
                if personal && interests.wants(PERSONAL, false) {
                    let _ = socket.emit(PERSONAL, &payload);
                }
                if interests.wants(MESSAGE, true) {
                    let _ = socket.emit(MESSAGE, &payload);
                }
            };
            match event {
                Wakeup::Round(event) => emit_message(event.message, true),
                Wakeup::Choice(event) => {
                    if event.answered
                        && let Some(prompt) = &choice_prompt
                    {
                        emit_message(prompt, false);
                    }
                    emit_message(event.message, true);
                }
                Wakeup::Deep(event) => {
                    if carries_message {
                        emit_message(event.message, true);
                    }
                    // The Deep room endpoint is personal. A delegated viewer's
                    // ordinary Chat timeline can still see its visible messages.
                    if personal && interests.wants(DEEP, true) {
                        let _ = socket.emit(DEEP, &json!({"data":{"room_id":room_id}}));
                    }
                }
            }
            if let Some(round) = round
                && interests.wants(ACTIVITY, true)
                && joined(&socket, &room)
            {
                let _ = socket.emit(
                    ACTIVITY,
                    &json!({"data": {
                        "room_id": room_id, "round_id": round,
                    }}),
                );
            }
        }
    }
}
