//! Typed requests to Conversation. Each operation runs on the caller’s transaction.
use crate::core::events::{Request, Reply};
use uuid::Uuid;
use super::{
    contracts::{AIMessage, InferenceError, InferenceOrigin, InferenceRequest},
    facade::OutputValidator,
    store::{InferenceAuthority, InferenceStore},
};
use crate::{app::inference::tool_adapter::{Context, ToolReceipt}, core::crypto::Encryption};
use chrono::{DateTime, Utc};
use sqlx::PgPool;
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum DeepDriver {
    Internal,
    ClaudeEmbedded,
}

impl DeepDriver {
    pub(crate) fn code(self) -> &'static str {
        match self {
            Self::Internal => "internal",
            Self::ClaudeEmbedded => "claude_embedded",
        }
    }
}

/// Trusted Deep worker state or a verified, scoped Claude credential.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct DeepClaim {
    pub session_id: Uuid,
    pub submission_id: Uuid,
    pub lease_token: Uuid,
    pub agent_id: i32,
    pub model_id: i32,
    pub model_code: String,
    pub reasoning_effort: Option<String>,
    pub request_limit: Option<u32>,
    pub driver: DeepDriver,
}

impl DeepClaim {
    pub fn origin(&self) -> InferenceOrigin {
        InferenceOrigin::Deep {
            session_id: self.session_id,
            submission_id: self.submission_id,
        }
    }

    pub fn permits(&self, request: &InferenceRequest) -> bool {
        request.origin == self.origin()
            && request.run_id == self.submission_id
            && request.llm_id == self.model_id
            && request.purpose == "conversation.deep"
            && request.parameters.additional.get("reasoning_effort").unwrap_or(&Value::Null)
                == &serde_json::json!(self.reasoning_effort.as_deref())
    }
}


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

/// Proofs are issued and inspected only by the owner of the enclosing round.
/// They cannot be constructed from credentials or persisted journal data.
pub(crate) trait RoundSources {
    type Native: Clone + Send + Sync;
    type Preparation: Clone + Eq + Send + Sync;
    fn same_source(previous:&Self::Native, current:&Self::Native) -> bool;
    fn permits(source:&Self::Native, request:&InferenceRequest) -> bool;
    fn identity(source:&Self::Native) -> (i32,Uuid,DateTime<Utc>);
    fn preparation_identity(source:&Self::Preparation) -> (i32,Uuid);
    fn matches_journal(source:&Self::Native,id:Uuid,authority:&InferenceAuthority,agent:Option<i32>,request:&InferenceRequest) -> bool;
    fn matches_preparation(source:&Self::Preparation,id:Uuid,frozen:&Value,authority:&InferenceAuthority,call:&super::store::CallAdmission<'_>) -> bool;
    async fn recheck(source:&Self::Native, tx:&mut Tx<'_>) -> Result<Self::Native,InferenceError>;
}

pub(crate) type NativeRoundSource = <crate::inference_bindings::Bindings as RoundSources>::Native;
pub(crate) type ObjectiveSource = <crate::inference_bindings::Bindings as RoundSources>::Preparation;

pub(crate) static NATIVE_ROUND_SOURCE: Request<for<'a> fn((&'a PgPool, Uuid, &'a InferenceRequest, &'a InferenceAuthority)) -> Reply<'a, Result<NativeRoundSource, InferenceError>>> = Request::new("inference.native_round_source");

pub(super) async fn native_round_source(pool: &PgPool, id: Uuid, request: &InferenceRequest, authority: &InferenceAuthority) -> Result<NativeRoundSource, InferenceError> {
    #[cfg(test)]
    crate::bind_domain_adapters();
    NATIVE_ROUND_SOURCE.emit((pool, id, request, authority)).await.map_err(|_| InferenceError::Storage)?
}

pub(crate) static CHECK_PREPARATION: Request<for<'a> fn((&'a PgPool, Uuid, &'a Value, &'a InferenceAuthority)) -> Reply<'a, Result<ObjectiveSource, InferenceError>>> = Request::new("inference.check_preparation");

pub(super) async fn check_preparation(pool: &PgPool, id: Uuid, frozen: &Value, authority: &InferenceAuthority) -> Result<ObjectiveSource, InferenceError> {
    #[cfg(test)]
    crate::bind_domain_adapters();
    CHECK_PREPARATION.emit((pool, id, frozen, authority)).await.map_err(|_| InferenceError::Storage)?
}
