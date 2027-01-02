//! Typed requests to Conversation. Each operation runs on the caller’s transaction.
use crate::core::events::{Request, Reply};
use uuid::Uuid;
use super::{
    contracts::{AIMessage, InferenceError, InferenceOrigin, InferenceRequest},
    facade::OutputValidator,
    store::{InferenceAuthority, InferenceStore},
};
use crate::{app::mcp::native::{Context, ToolReceipt}, core::crypto::Encryption};
use chrono::{DateTime, Utc};
use sqlx::PgPool;
use serde_json::Value;
type Tx<'a> = sqlx::Transaction<'a, sqlx::Postgres>;

pub(crate) struct CallScope {
    pub directory: Option<Context>,
    pub agent_id: i32,
    pub memory_requester: Option<i32>,
    pub conversation_round_id: Option<Uuid>,
    pub deep_session_id: Option<Uuid>,
    pub deep_submission_id: Option<Uuid>,
    pub lease_until: DateTime<Utc>,
}

pub(crate) struct Preparation {
    pub agent_id: i32,
    pub round_id: Uuid,
    pub lease_until: DateTime<Utc>,
    pub output_validator: OutputValidator,
}

pub(crate) static SUPERVISED_TOOLS: Request<
    for<'a> fn((&'a mut sqlx::PgConnection, Uuid, Uuid, i32, &'a Encryption)) -> Reply<'a, Result<Vec<ToolReceipt>, InferenceError>>,
> = Request::new("inference.supervised_tools");

pub(crate) async fn supervised_tools(
    db: &mut sqlx::PgConnection,
    round: Uuid,
    attempt: Uuid,
    agent: i32,
    key: &Encryption,
) -> Result<Vec<ToolReceipt>, InferenceError> {
    #[cfg(test)]
    crate::bind_domain_adapters();
    SUPERVISED_TOOLS.emit((db, round, attempt, agent, key)).await
        .map_err(|_| InferenceError::Storage)?
}

pub(crate) static INPUT_BUDGET: Request<
    for<'a> fn(&'a PgPool) -> Reply<'a, Result<usize, InferenceError>>,
> = Request::new("inference.input_budget");

pub(crate) async fn input_budget(pool: &PgPool) -> Result<usize, InferenceError> {
    #[cfg(test)]
    crate::bind_domain_adapters();
    INPUT_BUDGET.emit(pool).await
        .map_err(|_| InferenceError::Storage)?
}

pub(crate) static PROPOSE: Request<
    for<'a> fn((&'a PgPool, &'a Encryption, Uuid, Uuid, &'a [AIMessage], &'a [Value])) -> Reply<'a, Result<(), InferenceError>>,
> = Request::new("inference.propose");

pub(crate) async fn propose(
    pool: &PgPool,
    key: &Encryption,
    turn: Uuid,
    submission: Uuid,
    messages: &[AIMessage],
    declarations: &[Value],
) -> Result<(), InferenceError> {
    #[cfg(test)]
    crate::bind_domain_adapters();
    PROPOSE.emit((pool, key, turn, submission, messages, declarations)).await
        .map_err(|_| InferenceError::Storage)?
}

pub(crate) static RENEW_CALL: Request<
    for<'a> fn((&'a PgPool, Uuid, &'a InferenceRequest, &'a InferenceAuthority, Option<&'a Encryption>)) -> Reply<'a, Result<(), InferenceError>>,
> = Request::new("inference.renew_call");

pub(crate) async fn renew_call(
    pool: &PgPool,
    inference_id: Uuid,
    request: &InferenceRequest,
    authority: &InferenceAuthority,
    encryption: Option<&Encryption>,
) -> Result<(), InferenceError> {
    #[cfg(test)]
    crate::bind_domain_adapters();
    RENEW_CALL.emit((pool, inference_id, request, authority, encryption)).await
        .map_err(|_| InferenceError::Storage)?
}

pub(crate) static LOCK_DIRECTORY_ROOM: Request<
    for<'a> fn((&'a mut Tx<'_>, InferenceOrigin)) -> Reply<'a, Result<(), InferenceError>>,
> = Request::new("inference.lock_directory_room");

pub(crate) async fn lock_directory_room(
    tx: &mut Tx<'_>,
    origin: InferenceOrigin,
) -> Result<(), InferenceError> {
    #[cfg(test)]
    crate::bind_domain_adapters();
    LOCK_DIRECTORY_ROOM.emit((tx, origin)).await
        .map_err(|_| InferenceError::Storage)?
}

pub(crate) static PROJECT_TERMINAL: Request<
    for<'a> fn((&'a PgPool, &'a InferenceStore, Uuid, Option<&'a Encryption>)) -> Reply<'a, Result<(), InferenceError>>,
> = Request::new("inference.project_terminal");

pub(crate) async fn project_terminal(
    pool: &PgPool,
    store: &InferenceStore,
    inference_id: Uuid,
    encryption: Option<&Encryption>,
) -> Result<(), InferenceError> {
    #[cfg(test)]
    crate::bind_domain_adapters();
    PROJECT_TERMINAL.emit((pool, store, inference_id, encryption)).await
        .map_err(|_| InferenceError::Storage)?
}

pub(crate) static AUTHORIZE_CALL: Request<
    for<'a> fn((&'a mut Tx<'_>, Uuid, &'a InferenceRequest, &'a InferenceAuthority, Option<&'a Encryption>)) -> Reply<'a, Result<CallScope, InferenceError>>,
> = Request::new("inference.authorize_call");

pub(crate) async fn authorize_call(
    transaction: &mut Tx<'_>,
    inference_id: Uuid,
    request: &InferenceRequest,
    authority: &InferenceAuthority,
    encryption: Option<&Encryption>,
) -> Result<CallScope, InferenceError> {
    #[cfg(test)]
    crate::bind_domain_adapters();
    AUTHORIZE_CALL.emit((transaction, inference_id, request, authority, encryption)).await
        .map_err(|_| InferenceError::Storage)?
}

pub(crate) static AUTHORIZE_PROFILE_FOLLOW_UP: Request<
    for<'a> fn((&'a mut Tx<'_>, Uuid, &'a InferenceRequest, &'a InferenceAuthority, Option<&'a Encryption>)) -> Reply<'a, Result<CallScope, InferenceError>>,
> = Request::new("inference.authorize_profile_follow_up");

pub(crate) async fn authorize_profile_follow_up(
    transaction: &mut Tx<'_>,
    inference_id: Uuid,
    request: &InferenceRequest,
    authority: &InferenceAuthority,
    encryption: Option<&Encryption>,
) -> Result<CallScope, InferenceError> {
    #[cfg(test)]
    crate::bind_domain_adapters();
    AUTHORIZE_PROFILE_FOLLOW_UP.emit((transaction, inference_id, request, authority, encryption)).await
        .map_err(|_| InferenceError::Storage)?
}

pub(crate) static AUTHORIZE_PREPARATION: Request<
    for<'a> fn((&'a mut Tx<'_>, Uuid, &'a InferenceRequest, &'a Value, &'a InferenceAuthority)) -> Reply<'a, Result<Preparation, InferenceError>>,
> = Request::new("inference.authorize_preparation");

pub(crate) async fn authorize_preparation(
    db: &mut Tx<'_>,
    inference_id: Uuid,
    physical: &InferenceRequest,
    frozen: &Value,
    authority: &InferenceAuthority,
) -> Result<Preparation, InferenceError> {
    #[cfg(test)]
    crate::bind_domain_adapters();
    AUTHORIZE_PREPARATION.emit((db, inference_id, physical, frozen, authority)).await
        .map_err(|_| InferenceError::Storage)?
}
