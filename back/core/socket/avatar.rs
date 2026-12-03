//! Commit-bound invalidation sourced by User and consumed by the native Socket.IO server.

use axum::{Router, http::HeaderValue};
use galaris_database::{PgPool, Settings, notifications::Notifications};
use galaris_user::access::AccessAuthenticator;
use std::{future::Future, sync::Arc, time::Duration};
use tokio::{sync::watch, task::JoinHandle};

use crate::{
    Catalog, ChatCallEvents, ChatEventProjections, DocumentEventProjection, GoalEventProjection,
    NoResourceRooms, ResourceRooms, SocketHub, TaskEventProjections, chat_calls::ChatCallListener, chat_choices, chat_events,
    mount,
};

// Keep in sync with User's avatar transaction. The payload is only an account ID.
const CHANNEL: &str = "galaris_user_avatar";
const RETRY_DELAY: Duration = Duration::from_secs(2);
const SESSION_INTERVAL: Duration = Duration::from_secs(30);

/// Socket transport and its native avatar and session workers.
pub struct MountedAvatarStream {
    hub: SocketHub,
    pool: PgPool,
    avatar: AvatarListener,
    memory: CommitListener,
    documents: Option<CommitListener>,
    tasks: Option<CommitListener>,
    task_archival: Option<CommitListener>,
    goals: Option<CommitListener>,
    chat: Option<CommitListener>,
    choices: Option<CommitListener>,
    calls: Option<ChatCallListener>,
    sessions: JoinHandle<()>,
}

impl MountedAvatarStream {
    pub fn listener_status(&self) -> watch::Receiver<ListenerStatus> {
        self.avatar.status()
    }

    pub fn memory_listener_status(&self) -> watch::Receiver<ListenerStatus> {
        self.memory.status()
    }

    pub fn document_listener_status(&self) -> Option<watch::Receiver<ListenerStatus>> {
        self.documents.as_ref().map(CommitListener::status)
    }

    pub fn task_listener_status(&self) -> Option<watch::Receiver<ListenerStatus>> {
        self.tasks.as_ref().map(CommitListener::status)
    }

    pub fn task_archival_listener_status(&self) -> Option<watch::Receiver<ListenerStatus>> {
        self.task_archival.as_ref().map(CommitListener::status)
    }

    pub fn goal_listener_status(&self) -> Option<watch::Receiver<ListenerStatus>> {
        self.goals.as_ref().map(CommitListener::status)
    }

    pub fn chat_listener_status(&self) -> Option<watch::Receiver<ListenerStatus>> {
        self.chat.as_ref().map(CommitListener::status)
    }

    pub fn chat_choice_listener_status(&self) -> Option<watch::Receiver<ListenerStatus>> {
        self.choices.as_ref().map(CommitListener::status)
    }

    /// Drain local call notices, then stop consumers before closing their sockets and pool.
    pub async fn shutdown(self) {
        self.sessions.abort();
        let _ = self.sessions.await;
        if let Some(calls) = self.calls {
            calls.drain().await;
        }
        self.avatar.stop().await;
        self.memory.stop().await;
        if let Some(documents) = self.documents {
            documents.stop().await;
        }
        if let Some(tasks) = self.tasks {
            tasks.stop().await;
        }
        if let Some(archival) = self.task_archival {
            archival.stop().await;
        }
        if let Some(goals) = self.goals {
            goals.stop().await;
        }
        if let Some(chat) = self.chat {
            chat.stop().await;
        }
        if let Some(choices) = self.choices {
            choices.stop().await;
        }
        self.hub.close().await;
        self.pool.close().await;
    }
}

/// Adds native invalidation events without changing the existing Python socket mount.
/// Other domains must migrate their event policies before production switches.
pub fn mount_avatar_stream(
    router: Router,
    allowed_origin: HeaderValue,
    database: Settings,
    verifier: Arc<AccessAuthenticator>,
    document_events: Option<DocumentEventProjection>,
    task_events: Option<TaskEventProjections>,
    goal_events: Option<GoalEventProjection>,
    chat_events: Option<ChatEventProjections>,
) -> Result<(Router, MountedAvatarStream), String> {
    mount_avatar_stream_with_calls(
        router,
        allowed_origin,
        database,
        verifier,
        document_events,
        task_events,
        goal_events,
        chat_events,
        None,
    )
}

pub fn mount_avatar_stream_with_calls(
    router: Router,
    allowed_origin: HeaderValue,
    database: Settings,
    verifier: Arc<AccessAuthenticator>,
    document_events: Option<DocumentEventProjection>,
    task_events: Option<TaskEventProjections>,
    goal_events: Option<GoalEventProjection>,
    chat_events: Option<ChatEventProjections>,
    calls: Option<ChatCallEvents>,
) -> Result<(Router, MountedAvatarStream), String> {
    let pool = database.read_only_pool("galaris-socket", 4, Duration::from_secs(3))?;
    let mut catalog = Catalog::default();
    let rooms: Arc<dyn ResourceRooms> = if chat_events.is_some() || calls.is_some() {
        catalog = catalog.with_room(chat_events::ROOM);
        Arc::new(chat_events::ChatRooms {
            pool: pool.clone(),
            projects: chat_events,
            call_access: calls.as_ref().map(|calls| calls.room_access),
        })
    } else {
        Arc::new(NoResourceRooms)
    };
    let (router, hub) = mount(
        router,
        allowed_origin,
        catalog,
        pool.clone(),
        verifier,
        rooms,
    );
    let avatar = AvatarListener::start(&hub, database.clone());
    let memory = CommitListener::start(
        &hub,
        database.clone(),
        crate::memory_view::CHANNEL,
        |hub, payload| async move {
            if payload.is_none_or(|value| value.is_empty()) {
                hub.emit_memory_invalidation().await;
            }
        },
    );
    let documents = document_events.map(|project| {
        CommitListener::start(
            &hub,
            database.clone(),
            crate::document_update::CHANNEL,
            move |hub, payload| async move {
                hub.emit_document_wakeup(project, payload.filter(|value| !value.is_empty()))
                    .await;
            },
        )
    });
    let tasks = task_events.map(|project| {
        CommitListener::start(
            &hub,
            database.clone(),
            crate::task_events::CREATED,
            move |hub, payload| async move {
                hub.emit_task_created(project, payload).await;
            },
        )
    });
    let task_archival = task_events.map(|project| {
        CommitListener::start(
            &hub,
            database.clone(),
            crate::task_events::ARCHIVAL,
            move |hub, payload| async move {
                hub.emit_task_archival(project, payload).await;
            },
        )
    });
    let goals = goal_events.map(|project| {
        CommitListener::start(
            &hub,
            database.clone(),
            crate::goal_update::CHANNEL,
            move |hub, payload| async move {
                hub.emit_goal_update(project, payload).await;
            },
        )
    });
    let choices = chat_events
        .filter(|project| project.choice_message.is_some())
        .map(|project| {
            CommitListener::start(
                &hub,
                database.clone(),
                chat_choices::CHANNEL,
                move |hub, payload| async move {
                    hub.emit_choice_commit(project, payload).await;
                },
            )
        });
    let chat = chat_events.map(|project| {
        CommitListener::start(
            &hub,
            database,
            chat_events::CHANNEL,
            move |hub, payload| async move {
                hub.emit_chat_commit(project, payload).await;
            },
        )
    });
    let calls = calls.map(|calls| hub.listen_scoped_chat_calls(calls));
    let sessions = tokio::spawn({
        let hub = hub.clone();
        async move {
            loop {
                hub.check_sessions().await;
                tokio::time::sleep(SESSION_INTERVAL).await;
            }
        }
    });
    Ok((
        router,
        MountedAvatarStream {
            hub,
            pool,
            avatar,
            memory,
            documents,
            tasks,
            task_archival,
            goals,
            chat,
            choices,
            calls,
            sessions,
        },
    ))
}

#[derive(Clone, Copy, Default)]
pub struct ListenerStatus {
    pub connected: bool,
    pub restarts: u64,
}

struct CommitListener {
    status: watch::Receiver<ListenerStatus>,
    task: JoinHandle<()>,
}

impl CommitListener {
    fn start<F, Fut>(hub: &SocketHub, database: Settings, channel: &'static str, wakeup: F) -> Self
    where
        F: Fn(SocketHub, Option<String>) -> Fut + Send + 'static,
        Fut: Future<Output = ()> + Send + 'static,
    {
        let hub = hub.clone();
        let (control, status) = watch::channel(ListenerStatus::default());
        let task = tokio::spawn(async move {
            let mut was_connected = false;
            let mut state = ListenerStatus::default();
            loop {
                if let Ok(mut listener) = Notifications::connect(&database, channel).await {
                    if was_connected {
                        // NOTIFY is not a journal. Refetch existing authorized
                        // views after reconnect rather than invent a receipt.
                        wakeup(hub.clone(), None).await;
                        state.restarts = state.restarts.saturating_add(1);
                    }
                    was_connected = true;
                    state.connected = true;
                    control.send_replace(state);
                    while let Ok(Some(message)) = listener.receive().await {
                        wakeup(hub.clone(), Some(message.payload().to_owned())).await;
                    }
                    state.connected = false;
                    control.send_replace(state);
                }
                tokio::time::sleep(RETRY_DELAY).await;
            }
        });
        Self { status, task }
    }

    fn status(&self) -> watch::Receiver<ListenerStatus> {
        self.status.clone()
    }

    async fn stop(self) {
        self.task.abort();
        let _ = self.task.await;
    }
}

/// User-specific bridge also exposed to the wire qualification fixture.
pub struct AvatarListener(CommitListener);

impl AvatarListener {
    pub fn start(hub: &SocketHub, database: Settings) -> Self {
        Self(CommitListener::start(
            hub,
            database,
            CHANNEL,
            |hub, payload| async move {
                match payload {
                    None => {
                        hub.emit_avatar_invalidation(None).await;
                    }
                    Some(value) => {
                        if let Ok(owner) = value.parse::<i32>()
                            && owner > 0
                        {
                            hub.emit_avatar_changed(owner).await;
                        }
                    }
                }
            },
        ))
    }

    pub fn status(&self) -> watch::Receiver<ListenerStatus> {
        self.0.status()
    }

    pub async fn stop(self) {
        self.0.stop().await;
    }
}
