//! An inbound message requests a response inside its journal transaction.
//! The subscriber supplies the action, so a failed admission rolls back with the input.
use std::sync::{LazyLock, OnceLock};
use futures_util::future::BoxFuture;
use serde_json::Value;
use sqlx::{PgPool, Postgres, Transaction};
use uuid::Uuid;

use super::{external_ingress::{IngressError, Scope}, native_input::{Anchor, Target}};
use crate::{app::inference::contracts::{InferenceError, ModelSetting}, core::{crypto::Encryption, events::Events}};

pub(crate) const RESPONSE_REQUESTED: &str = "messenger.response_requested";
pub(crate) static REQUESTS: LazyLock<Events<Request>> = LazyLock::new(Events::default);

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Admission {
    GoalReply,
    Frozen { round: Uuid },
    AwaitingConsent { round: Uuid, decision: Uuid },
    Refused { round: Option<Uuid> },
    AlreadyLinked { round: Uuid },
    Deferred,
    Unavailable,
}

#[derive(Debug)]
pub(crate) enum TextRejection {
    ModeChanged(bool),
    Unsupported,
    Busy,
    ModelUnavailable(ModelIssue),
    Storage(sqlx::Error),
    Inference(InferenceError),
}

impl From<sqlx::Error> for TextRejection {
    fn from(error: sqlx::Error) -> Self {
        Self::Storage(error)
    }
}

#[derive(Debug)]
pub(crate) enum ModelIssue {
    Setting(ModelSetting),
    ImageInput,
    Deep,
    Work,
}

pub(crate) enum Mode<'a> {
    Standard { voice_session: Option<Uuid> },
    Deep { repository: Option<Uuid> },
    Redirect,
    Recovery { metadata: &'a Value, reply: Option<String> },
}

pub(crate) struct Native<'a> {
    pub target: &'a Target,
    pub message_id: Uuid,
    pub text: &'a str,
    pub language: &'a str,
    pub reply: Option<&'a Anchor>,
    pub image_uri: Option<&'a str>,
    pub role: Option<i32>,
    pub mode: Mode<'a>,
}

type Tx<'a> = Transaction<'a, Postgres>;
type ExternalHandler = for<'a, 'pool> fn(
    &'a mut Tx<'pool>, Scope, Uuid,
) -> BoxFuture<'a, Result<Admission, IngressError>>;
type NativeHandler = for<'a, 'pool> fn(
    &'a mut Tx<'pool>, &'a PgPool, Option<&'a Encryption>, Native<'a>,
) -> BoxFuture<'a, Result<(), TextRejection>>;

pub(crate) enum Request {
    External { message: Uuid, scope: Scope, handler: OnceLock<ExternalHandler> },
    Internal { message: Uuid, room: Uuid, handler: OnceLock<NativeHandler> },
}

fn missing() -> sqlx::Error {
    sqlx::Error::Protocol("Missing Messenger response subscriber".into())
}

pub(crate) async fn request_external(
    tx: &mut Tx<'_>, scope: Scope, message: Uuid,
) -> Result<Admission, IngressError> {
    let request = Request::External { message, scope, handler: OnceLock::new() };
    REQUESTS.emit(RESPONSE_REQUESTED, &request);
    let Request::External { handler, message, scope } = request else { unreachable!() };
    handler.into_inner().ok_or_else(missing)?(tx, scope, message).await
}

pub(crate) async fn request_native(
    tx: &mut Tx<'_>, pool: &PgPool, key: Option<&Encryption>, input: Native<'_>,
) -> Result<(), TextRejection> {
    let request = Request::Internal {
        message: input.message_id, room: input.target.room_id, handler: OnceLock::new(),
    };
    REQUESTS.emit(RESPONSE_REQUESTED, &request);
    let Request::Internal { handler, .. } = request else { unreachable!() };
    handler.into_inner().ok_or_else(missing)?(tx, pool, key, input).await
}
