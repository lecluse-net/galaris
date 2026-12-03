//! Committed Messenger Choice wakeups are message events, not round activity.

use galaris_database::{Error, PgConnection};
use std::{future::Future, pin::Pin};

use crate::{
    ChatEventProjections, SocketHub, chat_events::Wakeup, document_update::canonical_uuid,
};

pub(crate) const CHANNEL: &str = "galaris_chat_choice_commit";

/// Return the checked prompt ID from the same snapshot used for audience
/// authorization. An answer must also prove the changed Choice and new row.
pub type ChatChoiceEventProjection =
    for<'a> fn(
        &'a mut PgConnection,
        &'a str,
        &'a str,
        &'a str,
        bool,
    ) -> Pin<Box<dyn Future<Output = Result<Option<String>, Error>> + Send + 'a>>;

#[derive(Clone, Copy)]
pub(crate) struct Commit<'a> {
    pub room: &'a str,
    pub choice: &'a str,
    pub message: &'a str,
    pub answered: bool,
}

fn commit(payload: &str) -> Option<Commit<'_>> {
    let mut fields = payload.split(':');
    let answered = match fields.next()? {
        "prompt" => false,
        "answer" => true,
        _ => return None,
    };
    let room = fields.next().filter(|id| canonical_uuid(id))?;
    let choice = fields.next().filter(|id| canonical_uuid(id))?;
    let message = fields.next().filter(|id| canonical_uuid(id))?;
    fields.next().is_none().then_some(Commit {
        room,
        choice,
        message,
        answered,
    })
}

impl SocketHub {
    pub(crate) async fn emit_choice_commit(
        &self,
        projects: ChatEventProjections,
        payload: Option<String>,
    ) {
        if let Some(event) = payload.as_deref().and_then(commit) {
            self.emit_chat_wakeup(projects, Wakeup::Choice(event)).await;
        }
    }
}
