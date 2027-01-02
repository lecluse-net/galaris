//! Typed requests to Conversation. Each operation runs on the caller’s transaction.
use crate::core::events::{Request, Reply};
use uuid::Uuid;
use crate::{
    app::{
        inference::{contracts::{InferenceError, InferenceOrigin, InferenceRequest}, store::{InferenceAuthority, InferenceStore}},
        mcp::native::{Binding, Context, ToolReceipt},
    },
    core::crypto::Encryption,
};
use chrono::{DateTime, Utc};
use sqlx::PgPool;
type Tx<'a> = sqlx::Transaction<'a, sqlx::Postgres>;
type Cursor = (DateTime<Utc>, Uuid);

pub(crate) struct CallScope {
    pub directory: Option<Context>,
    pub memory_requester: Option<i32>,
    pub agent_id: i32,
    pub lease_until: DateTime<Utc>,
}

pub(crate) static WORKERS: std::sync::OnceLock<(&str, &str)> = std::sync::OnceLock::new();

pub(crate) static DRAIN: Request<
    for<'a> fn((&'a PgPool, &'a InferenceStore, Option<&'a Encryption>, Option<Cursor>)) -> Reply<'a, Result<(Option<Cursor>, bool), InferenceError>>,
> = Request::new("orchestration.drain");

pub(crate) async fn drain(
    pool: &PgPool,
    store: &InferenceStore,
    encryption: Option<&Encryption>,
    cursor: Option<Cursor>,
) -> Result<(Option<Cursor>, bool), InferenceError> {
    #[cfg(test)]
    crate::bind_domain_adapters();
    DRAIN.emit((pool, store, encryption, cursor)).await
        .map_err(|_| InferenceError::Storage)?
}

pub(crate) static RECOVER_TERMINAL: Request<
    for<'a> fn((&'a PgPool, &'a InferenceStore, Option<&'a Encryption>)) -> Reply<'a, Result<bool, InferenceError>>,
> = Request::new("orchestration.recover_terminal");

pub(crate) async fn recover_terminal(
    pool: &PgPool,
    store: &InferenceStore,
    encryption: Option<&Encryption>,
) -> Result<bool, InferenceError> {
    #[cfg(test)]
    crate::bind_domain_adapters();
    RECOVER_TERMINAL.emit((pool, store, encryption)).await
        .map_err(|_| InferenceError::Storage)?
}

pub(crate) static REMAINING: Request<
    for<'a> fn((&'a mut Tx<'_>, &'a Context)) -> Reply<'a, Result<usize, InferenceError>>,
> = Request::new("orchestration.remaining");

pub(crate) async fn remaining(
    tx: &mut Tx<'_>,
    context: &Context,
) -> Result<usize, InferenceError> {
    #[cfg(test)]
    crate::bind_domain_adapters();
    REMAINING.emit((tx, context)).await
        .map_err(|_| InferenceError::Storage)?
}

pub(crate) static RECORD: Request<
    for<'a> fn((&'a mut Tx<'_>, &'a Context, &'a [ToolReceipt], &'a [Binding], usize, &'a Encryption)) -> Reply<'a, Result<(), InferenceError>>,
> = Request::new("orchestration.record");

pub(crate) async fn record(
    tx: &mut Tx<'_>,
    context: &Context,
    reads: &[ToolReceipt],
    sensitive: &[Binding],
    added: usize,
    key: &Encryption,
) -> Result<(), InferenceError> {
    #[cfg(test)]
    crate::bind_domain_adapters();
    RECORD.emit((tx, context, reads, sensitive, added, key)).await
        .map_err(|_| InferenceError::Storage)?
}

pub(crate) static LOCK_DIRECTORY_ROOM: Request<
    for<'a> fn((&'a mut Tx<'_>, InferenceOrigin)) -> Reply<'a, Result<(), InferenceError>>,
> = Request::new("orchestration.lock_directory_room");

pub(crate) async fn lock_directory_room(
    tx: &mut Tx<'_>,
    origin: InferenceOrigin,
) -> Result<(), InferenceError> {
    #[cfg(test)]
    crate::bind_domain_adapters();
    LOCK_DIRECTORY_ROOM.emit((tx, origin)).await
        .map_err(|_| InferenceError::Storage)?
}

pub(crate) static AUTHORIZE_BOUND_CALL: Request<
    for<'a> fn((&'a mut Tx<'_>, Uuid, &'a InferenceRequest, &'a InferenceAuthority, Option<&'a Encryption>, bool)) -> Reply<'a, Result<CallScope, InferenceError>>,
> = Request::new("orchestration.authorize_bound_call");

pub(crate) async fn authorize_bound_call(
    transaction: &mut Tx<'_>,
    inference_id: Uuid,
    request: &InferenceRequest,
    authority: &InferenceAuthority,
    encryption: Option<&Encryption>,
    new_request: bool,
) -> Result<CallScope, InferenceError> {
    #[cfg(test)]
    crate::bind_domain_adapters();
    AUTHORIZE_BOUND_CALL.emit((transaction, inference_id, request, authority, encryption, new_request)).await
        .map_err(|_| InferenceError::Storage)?
}
