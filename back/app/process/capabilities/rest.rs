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
pub enum Operation<'a> {
    Bind { agent: i32, retry: bool, plan: Plan<'a> },
    Execute { executor: i32, target: &'a str, input: &'a Value, authority: Option<Authority<'a>> },
}

pub struct Authority<'a> {
    pub launcher: i32,
    pub node: &'a str,
    pub binding: &'a Value,
}

pub enum Outcome {
    Binding(Value),
    Ready(Prepared),
}

pub static SERVICE: Request<
    for<'a, 't> fn((&'a mut Tx<'t>, Option<&'a Encryption>, Operation<'a>)) -> Response<'a, Outcome>,
> = Request::new("process.rest_execution_requested");

pub async fn prepare(
    tx: &mut Tx<'_>, key: Option<&Encryption>, executor: i32, target: &str, input: &Value,
    authority: Option<Authority<'_>>,
) -> Result<Prepared, Error> {
    let request = Operation::Execute { executor, target, input, authority };
    match SERVICE.emit((tx, key, request)).await.map_err(|_| Error::Unknown)?? {
        Outcome::Ready(send) => Ok(send),
        Outcome::Binding(_) => Err(Error::Unknown),
    }
}
