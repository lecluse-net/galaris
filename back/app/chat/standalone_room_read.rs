//! Chat's human HTTP authorization and native text-room projection.

use galaris_agent::{authorization::{managed_for_read, managed_scope_for_read}, dialogue::{human_scope_for_read, task_driver_for_read}};
use galaris_conversation::standalone_command_catalog::{self, Catalogue};
use galaris_database::{Error, PgConnection, query_scalar};
use galaris_messenger::standalone_room_read as journal;
use serde::Serialize;

use crate::{
    standalone_recipients::{DocumentReaders, DocumentRejection},
    standalone_room_create::DOCUMENT_PRIVILEGES,
};

pub use journal::{MessagePage, Page, Pagination, Room, RoomList, Viewer};

#[path = "standalone_speech_read.rs"]
pub mod message_speech;

pub const READ_PRIVILEGES: &[&str] = &["CHAT_ACCESS"];
pub const STATUS_PRIVILEGES: &[&str] = &["CHAT_ACCESS", "MESSAGING_CONFIG_ACCESS", "MESSAGING_CONFIG_EDIT"];

pub struct Caller<'a> {
    pub user: i32,
    pub codes: &'a [String],
}

pub enum ReadFault {
    Denied,
    DocumentDenied,
    Unsupported(&'static str),
}

type Read<T> = Result<Result<T, ReadFault>, Error>;

const BRIDGE: ReadFault = ReadFault::Unsupported("External Messenger history requires its bridge.");
const DOCUMENT: ReadFault = ReadFault::Unsupported("Document-scoped Chat requires Document access resolution.");

#[derive(Serialize)]
pub struct Status {
    enabled: bool,
    chat_enabled: bool,
    max_attachment_bytes: u64,
    page_sizes: [u16; 5],
}

async fn setting(db: &mut PgConnection, name: &str) -> Result<Option<String>, Error> {
    query_scalar("SELECT value FROM public.params WHERE name=$1")
        .bind(name)
        .fetch_optional(db)
        .await
        .map(Option::flatten)
}

async fn enabled(db: &mut PgConnection) -> Result<bool, Error> {
    journal::native_chat_globally_enabled(db).await
}

pub async fn status(db: &mut PgConnection) -> Result<Status, Error> {
    let chat_enabled = enabled(db).await?;
    let megabytes = setting(db, "MESSENGER_CONTENT_MAX_MB").await?
        .as_deref().and_then(|value| value.trim().parse::<u64>().ok())
        .filter(|value| (1..=1_000).contains(value)).unwrap_or(1_000);
    Ok(Status {
        enabled: true,
        chat_enabled,
        max_attachment_bytes: megabytes * 1_000_000,
        page_sizes: [10, 20, 50, 100, 500],
    })
}

async fn viewer(
    db: &mut PgConnection,
    caller: &Caller<'_>,
    agent: Option<i32>,
) -> Read<Viewer> {
    let Some(agent) = agent else {
        return Ok(Ok(Viewer::Human {
            id: caller.user,
            permission_decide: caller.codes.iter().any(|code| code == "PERMISSION_DECIDE"),
            mail_edit: caller.codes.iter().any(|code| code == "MAIL_EDIT"),
        }));
    };
    if caller.codes.iter().any(|code| code == "CHAT_IMPERSONATE")
        && managed_for_read(db, agent, caller.user, caller.codes).await?
    {
        Ok(Ok(Viewer::Agent(agent)))
    } else {
        Ok(Err(ReadFault::Denied))
    }
}

fn document_gate(caller: &Caller<'_>) -> ReadFault {
    if has_document_privilege(caller) {
        DOCUMENT
    } else {
        ReadFault::DocumentDenied
    }
}

fn has_document_privilege(caller: &Caller<'_>) -> bool {
    caller.codes.iter().any(|code| DOCUMENT_PRIVILEGES.contains(&code.as_str()))
}

fn outcome<T>(read: journal::Read<T>) -> Result<T, ReadFault> {
    match read {
        journal::Read::Found(value) => Ok(value),
        journal::Read::NotMember => Err(ReadFault::Denied),
        journal::Read::BridgeRequired => Err(BRIDGE),
    }
}

fn apply_dialogue(room: &mut Room, allowed: &[i32]) {
    room.writable &= allowed.binary_search(&room.agent_id).is_ok();
    room.members.retain(|member| member.agent_id.is_none_or(|id| allowed.binary_search(&id).is_ok()));
}

/// The same resource assertion used by room and journal reads, for sibling
/// HTTP projections (for instance the Conversation activity timeline).
pub async fn can_read_room(
    db: &mut PgConnection,
    caller: Caller<'_>,
    room: &str,
    agent: Option<i32>,
) -> Result<bool, Error> {
    match viewer(db, &caller, agent).await? {
        Ok(viewer) => journal::can_read_room(db, viewer, room).await,
        Err(_) => Ok(false),
    }
}

/// The real browser interprets a missing scoped route as revocation. Return
/// the genuine Task-driver catalogue for its verified native direct room.
pub async fn commands(
    db: &mut PgConnection,
    caller: Caller<'_>,
    room: &str,
) -> Read<Catalogue> {
    let Some(agent) = native_dialogue_agent(db, caller, room).await? else {
        return Ok(Err(ReadFault::Denied));
    };
    let Some(driver) = task_driver_for_read(db, agent).await? else {
        return Ok(Err(ReadFault::Denied));
    };
    Ok(Ok(standalone_command_catalog::for_driver(&driver, true)))
}

/// Private native ownership and the live dialogue grant. Unlike ordinary room
/// history, specialized Agent controls are not retained after that grant ends.
pub async fn native_dialogue_agent(
    db: &mut PgConnection,
    caller: Caller<'_>,
    room: &str,
) -> Result<Option<i32>, Error> {
    let Some(owner) = journal::native_owner(db, caller.user, room).await? else {
        return Ok(None);
    };
    Ok(human_scope_for_read(db, caller.user, caller.codes).await?
        .binary_search(&owner.agent_id).is_ok().then_some(owner.agent_id))
}

/// Access proof for views that currently only support the internal channel.
pub async fn internal_room_access(
    db: &mut PgConnection,
    caller: Caller<'_>,
    room: &str,
    agent: Option<i32>,
) -> Read<()> {
    let viewer = match viewer(db, &caller, agent).await? {
        Ok(viewer) => viewer,
        Err(fault) => return Ok(Err(fault)),
    };
    Ok(match journal::text_room_service(db, viewer, room).await?.as_deref() {
        None => Err(ReadFault::Denied),
        Some("chat") => Ok(()),
        Some(_) => Err(BRIDGE),
    })
}

pub enum DictationTarget {
    Denied,
    ChatDisabled,
    AgentUnavailable,
    AgentId(i32),
}

/// Recheck the dictation gate from the caller's snapshot or reservation
/// transaction. No message is sent or loaded by an audio transcription.
pub async fn dictation_target(
    db: &mut PgConnection,
    caller: Caller<'_>,
    room: &str,
) -> Result<DictationTarget, Error> {
    if !caller.codes.iter().any(|code| code == "CHAT_SEND") {
        return Ok(DictationTarget::Denied);
    }
    let Some(owner) = journal::native_owner(db, caller.user, room).await? else {
        return Ok(DictationTarget::Denied);
    };
    let allowed = human_scope_for_read(db, caller.user, caller.codes).await?;
    if allowed.binary_search(&owner.agent_id).is_err() {
        return Ok(DictationTarget::Denied);
    }
    if !enabled(db).await? {
        return Ok(DictationTarget::ChatDisabled);
    }
    if !owner.available {
        return Ok(DictationTarget::AgentUnavailable);
    }
    Ok(DictationTarget::AgentId(owner.agent_id))
}

pub enum ListFault {
    Room(ReadFault),
    MissingDocument,
}

pub async fn list(
    db: &mut PgConnection,
    caller: Caller<'_>,
    agent: Option<i32>,
    document: Option<&str>,
    filters: RoomList,
    document_readers: DocumentReaders,
) -> Result<Result<Page<Room>, ListFault>, Error> {
    let viewer = match viewer(db, &caller, agent).await? {
        Ok(viewer) => viewer,
        Err(fault) => return Ok(Err(ListFault::Room(fault))),
    };
    let allowed_agents = if let Some(document) = document {
        if !has_document_privilege(&caller) {
            return Ok(Err(ListFault::Room(ReadFault::DocumentDenied)));
        }
        let mut candidates = journal::room_agent_ids(db, viewer, &filters).await?;
        if agent.is_some() && let Some(mut managed) = managed_scope_for_read(db, caller.user, caller.codes).await? {
            managed.sort_unstable();
            candidates.retain(|candidate| managed.binary_search(candidate).is_ok());
        }
        let manages_all = caller.codes.iter().any(|code| code == "AGENT_MANAGE_ALL");
        match document_readers(db, caller.user, manages_all, &candidates, document).await? {
            Ok(allowed) => Some(allowed),
            Err(DocumentRejection::Missing) => return Ok(Err(ListFault::MissingDocument)),
            Err(DocumentRejection::Denied) => return Ok(Err(ListFault::Room(ReadFault::DocumentDenied))),
        }
    } else {
        None
    };
    let chat_enabled = enabled(db).await?;
    let mut result = match outcome(journal::list(db, viewer, filters, chat_enabled, allowed_agents.as_deref()).await?) {
        Ok(result) => result,
        Err(fault) => return Ok(Err(ListFault::Room(fault))),
    };
    if agent.is_none() {
        let allowed = human_scope_for_read(db, caller.user, caller.codes).await?;
        for room in &mut result.items {
            apply_dialogue(room, &allowed);
        }
    }
    Ok(Ok(result))
}

pub async fn room(
    db: &mut PgConnection,
    caller: Caller<'_>,
    room: &str,
    agent: Option<i32>,
    document: Option<&str>,
) -> Read<Room> {
    let viewer = match viewer(db, &caller, agent).await? {
        Ok(viewer) => viewer,
        Err(fault) => return Ok(Err(fault)),
    };
    let chat_enabled = enabled(db).await?;
    let mut result = match outcome(journal::room(db, viewer, room, chat_enabled).await?) {
        Ok(result) => result,
        Err(fault) => return Ok(Err(fault)),
    };
    if document.is_some() {
        return Ok(Err(document_gate(&caller)));
    }
    apply_dialogue(&mut result, &human_scope_for_read(db, caller.user, caller.codes).await?);
    Ok(Ok(result))
}

pub async fn messages(
    db: &mut PgConnection,
    caller: Caller<'_>,
    room: &str,
    agent: Option<i32>,
    page: Pagination,
) -> Read<MessagePage> {
    let viewer = match viewer(db, &caller, agent).await? {
        Ok(viewer) => viewer,
        Err(fault) => return Ok(Err(fault)),
    };
    Ok(outcome(journal::messages(db, viewer, room, page).await?))
}

pub async fn published_preview_references(
    db: &mut PgConnection, caller: Caller<'_>, room: &str, message: &str, agent: Option<i32>,
) -> Read<Option<journal::message_previews::References>> {
    let viewer = match viewer(db, &caller, agent).await? {
        Ok(viewer) => viewer,
        Err(fault) => return Ok(Err(fault)),
    };
    Ok(outcome(journal::message_previews::references(db, viewer, room, message).await?))
}
