//! Typed requests to Conversation. Each operation runs on the caller’s transaction.
use crate::core::events::{Request, Reply};
use uuid::Uuid;
use crate::app::inference::contracts::InferenceError;
use sqlx::PgConnection;
use serde::{Deserialize, Serialize};
use serde_json::Value;
type Tx<'a> = sqlx::Transaction<'a, sqlx::Postgres>;

#[derive(Clone, Serialize, Deserialize)]
pub(crate) struct RoundReferences {
    pub(crate) round: Uuid,
    pub(crate) session: Option<Uuid>,
    pub(crate) agent: i32,
    pub(crate) messages: Vec<Uuid>,
    pub(crate) links: Vec<Uuid>,
    pub(crate) amendments: Vec<Uuid>,
    pub(crate) processes: Vec<Uuid>,
    pub(crate) calls: Vec<Uuid>,
}

type Extract = fn(&Value) -> Result<Option<RoundReferences>, InferenceError>;
pub(crate) static EXTRACT: std::sync::OnceLock<Extract> = std::sync::OnceLock::new();

pub(crate) fn file(body: &Value) -> Result<Option<RoundReferences>, InferenceError> {
    #[cfg(test)]
    crate::bind_domain_adapters();
    EXTRACT.get().ok_or(InferenceError::Storage)?(body)
}

pub(crate) static INSPECT_ROUND: Request<
    for<'a> fn((&'a mut PgConnection, Option<i32>, Option<&'a [i32]>, Uuid)) -> Reply<'a, Result<String, InferenceError>>,
> = Request::new("file_share.inspect_round");

pub(crate) async fn inspect_round(
    db: &mut PgConnection,
    owner: Option<i32>,
    members: Option<&[i32]>,
    round: Uuid,
) -> Result<String, InferenceError> {
    #[cfg(test)]
    crate::bind_domain_adapters();
    INSPECT_ROUND.emit((db, owner, members, round)).await
        .map_err(|_| InferenceError::Storage)?
}

pub(crate) static BROWSE_ROUNDS: Request<
    for<'a> fn((&'a mut Tx<'_>, Option<&'a [i32]>, bool, Option<&'a str>, &'a str, usize, usize)) -> Reply<'a, Result<Vec<Value>, sqlx::Error>>,
> = Request::new("file_share.browse_rounds");

pub(crate) async fn browse_rounds(
    tx: &mut Tx<'_>,
    scope: Option<&[i32]>,
    audio: bool,
    id: Option<&str>,
    query: &str,
    offset: usize,
    limit: usize,
) -> Result<Vec<Value>, sqlx::Error> {
    #[cfg(test)]
    crate::bind_domain_adapters();
    BROWSE_ROUNDS.emit((tx, scope, audio, id, query, offset, limit)).await
        .map_err(|error| sqlx::Error::Protocol(error.to_string()))?
}

pub(crate) static FETCH: Request<
    for<'a> fn((&'a mut Tx<'_>, i32, &'a str, Uuid)) -> Reply<'a, Result<Value, InferenceError>>,
> = Request::new("file_share.fetch");

pub(crate) async fn fetch(
    tx: &mut Tx<'_>,
    agent: i32,
    medium: &str,
    id: Uuid,
) -> Result<Value, InferenceError> {
    #[cfg(test)]
    crate::bind_domain_adapters();
    FETCH.emit((tx, agent, medium, id)).await
        .map_err(|_| InferenceError::Storage)?
}

pub(crate) static MATCHING: Request<
    for<'a> fn((&'a mut Tx<'_>, i32, &'a str, &'a str, i64, i64)) -> Reply<'a, Result<Vec<Value>, InferenceError>>,
> = Request::new("file_share.matching");

pub(crate) async fn matching(
    tx: &mut Tx<'_>,
    agent: i32,
    medium: &str,
    query: &str,
    offset: i64,
    limit: i64,
) -> Result<Vec<Value>, InferenceError> {
    #[cfg(test)]
    crate::bind_domain_adapters();
    MATCHING.emit((tx, agent, medium, query, offset, limit)).await
        .map_err(|_| InferenceError::Storage)?
}

pub(crate) static AUTHORIZE_OBSERVATION: Request<
    for<'a> fn((&'a mut Tx<'_>, i32, &'a str, &'a [Uuid])) -> Reply<'a, Result<(), InferenceError>>,
> = Request::new("file_share.authorize_observation");

pub(crate) async fn authorize_observation(
    tx: &mut Tx<'_>, agent: i32, medium: &str, ids: &[Uuid],
) -> Result<(), InferenceError> {
    #[cfg(test)]
    crate::bind_domain_adapters();
    AUTHORIZE_OBSERVATION.emit((tx, agent, medium, ids)).await
        .map_err(|_| InferenceError::Storage)?
}

pub(crate) static AUTHORIZE_FILE: Request<
    for<'a> fn((&'a RoundReferences, &'a mut Tx<'_>, i32)) -> Reply<'a, Result<(), InferenceError>>,
> = Request::new("file_share.authorize_file");

pub(crate) async fn authorize_file(scope: &RoundReferences, tx: &mut Tx<'_>, agent: i32) -> Result<(), InferenceError> {
    #[cfg(test)]
    crate::bind_domain_adapters();
    AUTHORIZE_FILE.emit((scope, tx, agent)).await
        .map_err(|_| InferenceError::Storage)?
}
