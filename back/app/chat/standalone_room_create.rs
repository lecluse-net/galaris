//! Admission of a private native Chat room. Messenger owns all journal rows.

use std::{future::Future, pin::Pin};

use galaris_agent::dialogue::lock_human_dialogue_for_choice;
use galaris_database::{Error, Postgres, Transaction, query_scalar};
use galaris_messenger::{standalone_room_create as journal, standalone_room_read::native_chat_globally_enabled};
use serde::Deserialize;

use crate::standalone_room_read::{self as rooms, Caller, Room};

pub type Tx<'a> = Transaction<'a, Postgres>;
pub type Resolution<'a, T> = Pin<Box<dyn Future<Output = Result<T, Error>> + Send + 'a>>;
pub const MANAGE: &[&str] = &["CHAT_MANAGE"];
pub const TOPIC_EDIT: &str = "TOPIC_EDIT";
pub const DOCUMENT_PRIVILEGES: &[&str] = &["DOCUMENT_ACCESS", "DOCUMENT_EDIT", "DOCUMENT_ADMIN"];

#[derive(Clone, Copy)]
pub struct ContextChecks {
    pub topic: for<'a> fn(&'a mut Tx<'_>, &'a str) -> Resolution<'a, bool>,
    pub lock_document: for<'a> fn(&'a mut Tx<'_>) -> Resolution<'a, ()>,
    pub document: for<'a> fn(&'a mut Tx<'_>, i32, bool, i32, &'a str) -> Resolution<'a, DocumentVerdict>,
}

pub enum DocumentVerdict { Missing, HumanDenied, AgentDenied, Allowed }

pub struct Scope<'a> {
    pub caller: Caller<'a>,
    pub manages_all: bool,
    pub may_edit_topic: bool,
    pub may_access_document: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Input {
    pub agent_id: i32,
    pub document_id: Option<String>,
    pub label: Option<String>,
    pub topic_id: Option<String>,
    #[serde(default = "show_last_message")]
    pub show_last_message: bool,
}

fn show_last_message() -> bool { true }

pub enum Rejection { Disabled, Missing, TopicDenied, MissingTopic, MissingDocument, DocumentDenied, AgentDocumentDenied }

/// No subordinate owner commits. Returning a failed projection must not
/// leave a Room or participants that the authenticated creator cannot reopen.
pub async fn create(tx: &mut Tx<'_>, scope: Scope<'_>, input: &Input, checks: ContextChecks)
    -> Result<Result<Room, Rejection>, Error>
{
    // Order against the existing preference update if the explicit row is
    // present. Messenger keeps the interpretation of the channel policy.
    query_scalar::<_, String>("SELECT name FROM public.params WHERE name='MESSENGER_ENABLED_CHANNELS' FOR SHARE")
        .fetch_optional(&mut **tx).await?;
    if !native_chat_globally_enabled(tx).await? { return Ok(Err(Rejection::Disabled)); }
    let requester = scope.caller.user;
    if !lock_human_dialogue_for_choice(tx, input.agent_id, requester, scope.manages_all).await? {
        return Ok(Err(Rejection::Missing));
    }
    if let Some(document) = input.document_id.as_deref() {
        if !scope.may_access_document { return Ok(Err(Rejection::DocumentDenied)); }
        match (checks.document)(tx, requester, scope.manages_all, input.agent_id, document).await? {
            DocumentVerdict::Missing => return Ok(Err(Rejection::MissingDocument)),
            DocumentVerdict::HumanDenied => return Ok(Err(Rejection::DocumentDenied)),
            DocumentVerdict::AgentDenied => return Ok(Err(Rejection::AgentDocumentDenied)),
            DocumentVerdict::Allowed => {}
        }
    }
    if let Some(topic) = input.topic_id.as_deref() {
        if !scope.may_edit_topic { return Ok(Err(Rejection::TopicDenied)); }
        if !(checks.topic)(tx, topic).await? { return Ok(Err(Rejection::MissingTopic)); }
    }
    let Some(room) = journal::create(tx, requester, input.agent_id, input.label.as_deref(), input.topic_id.as_deref(),
        input.show_last_message).await? else { return Ok(Err(Rejection::Missing)); };
    let projected = rooms::room(tx, scope.caller, &room, None, None).await?;
    Ok(Ok(projected.map_err(|_| Error::Protocol("New private Chat room could not be reopened by its owner".into()))?))
}
