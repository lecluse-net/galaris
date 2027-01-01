//! Typed activity requests. A receipt belongs to the current transaction.
//! Human answers arrive later and are correlated by run and attempt.
pub mod answers;
pub mod files;
pub mod external;
pub mod rest;
pub mod work;
pub mod engines;
pub mod tools;
use crate::core::events::{Reply, Request};
use serde_json::Value;
use sqlx::{Postgres, Transaction};
use uuid::Uuid;

type Tx<'a> = Transaction<'a, Postgres>;
pub type Destination = (i32, i32, i32);

pub enum DeliveryError {
    Denied,
    Storage,
    Language(sqlx::Error),
}

pub struct Question<'a> {
    pub agent: i32,
    pub user: i32,
    pub run: Uuid,
    pub attempt: Uuid,
    pub title: &'a str,
    pub prompt: &'a str,
    pub outputs: Value,
    pub kind: QuestionKind<'a>,
}

pub enum QuestionKind<'a> {
    Human { binary: bool, input: &'a Value },
    Activity { id: Uuid, destination: Destination },
}

pub struct Withdrawal<'a> {
    pub id: Uuid,
    pub agent: i32,
    pub attempt: Uuid,
    pub run: Uuid,
    pub room: Option<&'a str>,
}

type Delivery<T> = Result<T, DeliveryError>;
pub static QUESTION: Request<
    for<'a, 't> fn((&'a mut Tx<'t>, Question<'a>)) -> Reply<'a, Delivery<Uuid>>,
> = Request::new("process.question_requested");
pub static DESTINATION: Request<
    for<'a, 't> fn((&'a mut Tx<'t>, i32, i32)) -> Reply<'a, Delivery<Destination>>,
> = Request::new("process.question_destination_requested");
pub static WITHDRAW: Request<
    for<'a, 't> fn((&'a mut Tx<'t>, Withdrawal<'a>)) -> Reply<'a, Result<bool, sqlx::Error>>,
> = Request::new("process.question_withdrawal_requested");

use sqlx::{PgConnection, PgPool};

#[derive(sqlx::FromRow, serde::Serialize)]
pub struct ProcessCall {
    #[serde(skip)]
    pub process_run_id: Uuid,
    id: Uuid,
    pub work_id: Option<Uuid>,
    purpose: Option<String>,
    provider_name: String,
    requested_model: String,
    effective_model: String,
    status: String,
    duration: f64,
    input_tokens: i32,
    cache_read_tokens: i32,
    output_tokens: i32,
    total_tokens: i32,
    cost: f64,
    error: Option<String>,
    started_at: chrono::DateTime<chrono::Utc>,
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Tier {
    profile_id: Option<i32>,
    model_field: Option<String>,
    fallback_profile_id: Option<i32>,
}

pub enum Selector {
    Explicit(i32),
    Gate {
        profile: Option<i32>,
        alternate: Option<i32>,
    },
    Text {
        profile: Option<i32>,
        tier: String,
    },
}

impl Selector {
    pub fn parse(
        explicit: Option<&Value>,
        profile: Option<&Value>,
        task: bool,
    ) -> Option<Self> {
        match (explicit, profile) {
            (Some(value), None) => Some(Self::Explicit(
                i32::try_from(value.as_i64().filter(|id| *id > 0)?).ok()?,
            )),
            (None, Some(profile)) => {
                let selection: Tier = serde_json::from_value(profile.clone()).ok()?;
                let tier = selection
                    .model_field
                    .unwrap_or_else(|| "text_standard_llm_id".into());
                if selection.profile_id.is_some_and(|id| id <= 0)
                    || selection.fallback_profile_id.is_some_and(|id| id <= 0)
                {
                    return None;
                }
                if !task {
                    return (tier == "decision_llm_id").then_some(Self::Gate {
                        profile: selection.profile_id,
                        alternate: selection.fallback_profile_id,
                    });
                }
                if selection.fallback_profile_id.is_some()
                    || !matches!(
                        tier.as_str(),
                        "text_ultra_low_llm_id"
                            | "text_low_llm_id"
                            | "text_standard_llm_id"
                            | "text_high_llm_id"
                    )
                {
                    return None;
                }
                Some(Self::Text {
                    profile: selection.profile_id,
                    tier,
                })
            }
            _ => None,
        }
    }

}

pub struct Occurrence {
    pub run: Uuid,
    pub node: Uuid,
    pub attempt: Uuid,
    pub agent: i32,
    pub requester: i32,
    pub identity: Uuid,
    pub task: bool,
}

pub struct ModelRequest<'a> {
    pub pool: &'a PgPool,
    pub run: Uuid,
    pub node: Uuid,
    pub agent: i32,
    pub selector: &'a Selector,
    pub prompt: &'a str,
    pub inputs: &'a Value,
    pub task: bool,
    pub attempt: Uuid,
    pub pending: Option<Uuid>,
}

pub enum ModelReply {
    Waiting,
    Deferred,
    Failed,
    Decided(Value),
}

type DbReply<'a, T> = Reply<'a, Result<T, sqlx::Error>>;
pub static INFERENCE: Request<
    for<'a, 't> fn((&'a mut Tx<'t>, ModelRequest<'a>)) -> DbReply<'a, ModelReply>,
> = Request::new("process.inference_requested");
pub static MODEL_INPUT: Request<
    for<'a> fn((&'a mut PgConnection, Uuid, Uuid, Uuid)) -> DbReply<'a, (String, Value)>,
> = Request::new("process.model_input_requested");
pub static CALLS: Request<
    for<'a> fn((&'a mut PgConnection, &'a [Uuid])) -> DbReply<'a, Vec<ProcessCall>>,
> = Request::new("process.model_calls_requested");
pub static MODELS: Request<
    for<'a> fn(&'a mut PgConnection) -> DbReply<'a, Vec<Value>>,
> = Request::new("process.models_requested");
pub static PROFILES: Request<
    for<'a> fn(&'a mut PgConnection) -> DbReply<'a, Value>,
> = Request::new("process.profiles_requested");

pub fn unavailable(error: crate::core::events::Unhandled) -> sqlx::Error {
    sqlx::Error::Protocol(error.to_string())
}

pub struct Preparation {
    pub id: Uuid,
    pub message: String,
    pub attached: Value,
    pub scope: Value,
    pub origin: Uuid,
    pub prior: Value,
}

pub struct Save<'a> {
    pub origin: Uuid,
    pub room: Uuid,
    pub user: i32,
    pub workflow: &'a str,
    pub prior: &'a Value,
    pub dossier: &'a Value,
}

pub static PREPARE: Request<
    for<'a> fn((&'a mut PgConnection, Uuid, Uuid, i32, i32, &'a str)) -> DbReply<'a, Option<Preparation>>,
> = Request::new("process.conversation_input_requested");
pub static SAVE: Request<
    for<'a> fn((&'a mut PgConnection, Save<'a>)) -> DbReply<'a, bool>,
> = Request::new("process.conversation_save_requested");
pub static LINK: Request<
    for<'a> fn((&'a mut PgConnection, Uuid, Uuid, i32)) -> DbReply<'a, ()>,
> = Request::new("process.conversation_link_requested");

use crate::core::http::ApiError;
pub static DOCUMENT_METADATA: Request<
    for<'a, 't> fn((&'a mut Tx<'t>, i32, Option<i32>, i32, &'a str)) -> DbReply<'a, Option<Value>>,
> = Request::new("process.document_metadata_requested");
#[cfg(target_os = "linux")]
pub static MEDIA: Request<
    for<'a> fn((&'a str, &'a str, &'a [u8], &'a mut crate::core::storage::StagedFile))
        -> Reply<'a, Result<String, ApiError>>,
> = Request::new("process.attachment_media_requested");
pub static CHANGES: Request<
    fn((String, String)) -> Reply<'static, Result<(usize, usize), ApiError>>,
> = Request::new("process.line_changes_requested");
pub static CANONICAL: Request<
    for<'a> fn(&'a str) -> Reply<'a, Result<String, &'static str>>,
> = Request::new("process.canonical_data_requested");

pub(super) async fn canonical_data(input: &str) -> Result<String, &'static str> {
    CANONICAL.emit(input).await.map_err(|error| error.0)?
}

pub enum Observation {
    Running,
    Capacity,
    Unknown,
    Call(Value),
    Stopped(Option<Value>),
    Unavailable,
    Invalid,
}


pub enum CodeAction {
    Execute(Vec<u8>),
    Reply { call: Uuid, payload: Vec<u8> },
    Observe,
    Cancel,
}

pub struct CodeRequest {
    pub invocation: Uuid,
    pub origin: String,
    pub action: CodeAction,
}

pub static CODE_ORIGIN: Request<fn(()) -> Reply<'static, Option<String>>> =
    Request::new("process.code_origin_requested");
pub static CODE: Request<fn(CodeRequest) -> Reply<'static, Observation>> =
    Request::new("process.code_execution_requested");

pub(super) async fn code_origin() -> Option<String> {
    CODE_ORIGIN.emit(()).await.ok().flatten()
}

pub(super) async fn execute_code(request: CodeRequest) -> Observation {
    CODE.emit(request).await.unwrap_or(Observation::Unavailable)
}

pub static STOP_INFERENCE: Request<
    for<'a> fn((&'a mut PgConnection, Uuid, Uuid, Uuid, Uuid)) -> Reply<'a, Result<bool, ApiError>>,
> = Request::new("process.inference_cancellation_requested");

/// Remote discovery precedes the caller's snapshot. Revalidate local routes
/// in that snapshot before returning any names.
pub type ResolveDirectory = Box<
    dyn for<'a, 't> FnOnce(&'a mut Tx<'t>) -> DbReply<'a, Vec<(i32, String)>> + Send,
>;
pub static DIRECTORY: Request<
    for<'a> fn((&'a crate::core::http::AppState, &'a crate::core::user::Actor,
        &'a axum::http::HeaderMap, i32, &'static [&'static str]))
        -> Reply<'a, Result<ResolveDirectory, ApiError>>,
> = Request::new("process.human_directory_requested");

// None covers every launcher. An empty set grants no additional access.
pub struct Visibility {
    pub launchers: Option<Vec<i32>>,
    pub ambiguous: bool,
}
pub static VISIBILITY: Request<
    for<'a> fn((&'a mut PgConnection, i32)) -> DbReply<'a, Visibility>,
> = Request::new("process.visibility_requested");

pub async fn visibility(db: &mut PgConnection, agent: Option<i32>) -> Result<Visibility, sqlx::Error> {
    match agent {
        Some(id) => VISIBILITY.emit((db, id)).await.map_err(unavailable)?,
        None => Ok(Visibility { launchers: Some(Vec::new()), ambiguous: false }),
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CapabilityError {
    Unavailable(&'static str),
    Forbidden,
    InvalidRequest(&'static str),
    Storage,
}

impl std::fmt::Display for CapabilityError {
    fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        out.write_str(match self {
            Self::Forbidden => "Process access denied",
            Self::InvalidRequest(detail) | Self::Unavailable(detail) => detail,
            Self::Storage => "Process storage error",
        })
    }
}

impl std::error::Error for CapabilityError {}

impl From<crate::app::agent::directory::DirectoryError> for CapabilityError {
    fn from(error: crate::app::agent::directory::DirectoryError) -> Self {
        use crate::app::agent::directory::DirectoryError;
        match error {
            DirectoryError::InvalidRequest(detail) => Self::InvalidRequest(detail),
            DirectoryError::Unavailable(detail) => Self::Unavailable(detail),
            DirectoryError::Forbidden => Self::Forbidden,
            DirectoryError::Storage => Self::Storage,
        }
    }
}

pub static VISIBLE_ROOMS: Request<
    for<'a> fn((&'a mut PgConnection, i32, &'a [Uuid])) -> DbReply<'a, Vec<Uuid>>,
> = Request::new("process.visible_question_rooms_requested");

// A notification only identifies candidates. Owners report which attempts
// still wait for an external result in the current transaction.
type Waiting = Request<
    for<'a> fn((&'a mut PgConnection, &'a [Uuid])) -> DbReply<'a, Vec<Uuid>>,
>;
pub static WAITING_MODELS: Waiting = Request::new("process.pending_model_calls_requested");
pub static WAITING_WORK: Request<
    for<'a> fn((&'a mut PgConnection, &'a [Uuid], &'a [Uuid])) -> DbReply<'a, Vec<Uuid>>,
> = Request::new("process.pending_activities_requested");

pub static LINKED_RUNS: Request<
    for<'a> fn((&'a mut PgConnection, &'a [Uuid])) -> DbReply<'a, Vec<Uuid>>,
> = Request::new("process.linked_runs_requested");
pub static DOSSIER_LINK: Request<
    for<'a> fn((&'a mut PgConnection, Uuid, Uuid, Uuid)) -> DbReply<'a, bool>,
> = Request::new("process.dossier_link_requested");

pub static ROOM_RUNS: Request<
    for<'a> fn((&'a mut PgConnection, Uuid, i32)) -> DbReply<'a, Vec<Uuid>>,
> = Request::new("process.room_runs_requested");

type Protected = Request<for<'a> fn((&'a mut PgConnection, &'a [Uuid])) -> DbReply<'a, Vec<Uuid>>>;
pub static PROTECTED_WORK: Protected = Request::new("process.protected_work_requested");
pub static PENDING_NOTIFICATIONS: Protected = Request::new("process.pending_notifications_requested");
pub static LAB_RUNS: Protected = Request::new("process.lab_runs_requested");

#[derive(sqlx::FromRow, serde::Serialize)]
pub struct Consumption {
    pub run_id: Uuid,
    pub work_id: Option<Uuid>,
    pub correlation_ref: Option<String>,
    pub calls: i64,
    pub estimated_calls: i64,
    pub cost: f64,
    pub inference_cost: f64,
    pub duration: f64,
    pub total_tokens: i64,
}

pub static CONSUMPTION: Request<
    for<'a> fn((&'a mut PgConnection, &'a [Uuid], bool)) -> DbReply<'a, Vec<Consumption>>,
> = Request::new("process.consumption_requested");
