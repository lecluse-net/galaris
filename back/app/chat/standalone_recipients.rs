//! Live Chat recipient scope for the home page and the new-conversation form.

use std::{future::Future, pin::Pin};

use galaris_agent::dialogue::human_scope_for_read;
use galaris_database::{Error, PgConnection};
use galaris_messenger::{
    standalone_recipients::{self as messenger, Catalogue},
    standalone_room_read::native_chat_globally_enabled,
};

use crate::{standalone_room_create::DOCUMENT_PRIVILEGES, standalone_room_read::Caller};

#[derive(Clone, Copy)]
pub enum DocumentRejection {
    Missing,
    Denied,
}

pub enum Rejection {
    Disabled,
    Document(DocumentRejection),
}

pub type DocumentResult<'a> =
    Pin<Box<dyn Future<Output = Result<Result<Vec<i32>, DocumentRejection>, Error>> + Send + 'a>>;
pub type DocumentReaders =
    for<'a> fn(&'a mut PgConnection, i32, bool, &'a [i32], &'a str) -> DocumentResult<'a>;

pub struct Filter<'a> {
    pub search: &'a str,
    pub page: i64,
    pub page_size: Option<i64>,
    pub document_id: Option<&'a str>,
}

pub async fn project(
    db: &mut PgConnection,
    caller: Caller<'_>,
    filter: Filter<'_>,
    readers: DocumentReaders,
) -> Result<Result<Catalogue, Rejection>, Error> {
    if !native_chat_globally_enabled(db).await? {
        return Ok(Err(Rejection::Disabled));
    }
    let has = |code: &str| caller.codes.iter().any(|grant| grant == code);
    if filter.document_id.is_some() && !DOCUMENT_PRIVILEGES.iter().any(|code| has(code)) {
        return Ok(Err(Rejection::Document(DocumentRejection::Denied)));
    }
    let mut scope = human_scope_for_read(db, caller.user, caller.codes).await?;
    if let Some(document) = filter.document_id {
        match readers(db, caller.user, has("AGENT_MANAGE_ALL"), &scope, document).await? {
            Ok(allowed) => scope = allowed,
            Err(reason) => return Ok(Err(Rejection::Document(reason))),
        }
    }
    Ok(Ok(messenger::list(
        db,
        caller.user,
        &scope,
        filter.search,
        filter.page,
        filter.page_size,
    )
    .await?))
}
