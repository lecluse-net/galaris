//! An accepted REST intent produces a lazy, single-use reply. Drive it only
//! after the durable transition to started commits.
use super::{Reply, Request, Tx, Value};
use crate::core::crypto::Encryption;

#[derive(Debug)]
pub enum Error {
    Denied,
    Rejected,
    Storage(sqlx::Error),
    Unknown,
}

pub type Prepared = Reply<'static, Result<Value, Error>>;
type Response<'a, T> = Reply<'a, Result<T, Error>>;
/// The provider seals the execution context and owns its persisted format.
pub type Plan<'a> = Vec<(&'a str, i32, &'a str)>;
pub static ADMIT: Request<
    for<'a,'t> fn((&'a mut Tx<'t>, &'a Encryption, i32, bool, Plan<'a>))
        -> Response<'a, serde_json::Map<String, Value>>,
> = Request::new("process.rest_admission_requested");
pub struct Dispatch<'a> {
    pub launcher: i32,
    pub executor: i32,
    pub target: &'a str,
    pub input: &'a Value,
    pub node: &'a str,
    pub snapshot: &'a Value,
}
pub static DISPATCH: Request<
    for<'a,'t> fn((&'a mut Tx<'t>, &'a Encryption, Dispatch<'a>)) -> Response<'a, Option<Prepared>>,
> = Request::new("process.rest_dispatch_requested");
pub static PREPARE: Request<
    for<'a, 't> fn((&'a mut Tx<'t>, Option<&'a Encryption>, i32, &'a str, &'a Value))
        -> Response<'a, Prepared>,
> = Request::new("process.rest_execution_requested");

pub async fn prepare(
    tx: &mut Tx<'_>, key: Option<&Encryption>, agent: i32, service: &str, data: &Value,
) -> Result<Prepared, Error> {
    PREPARE.emit((tx, key, agent, service, data)).await.map_err(|_| Error::Unknown)?
}
