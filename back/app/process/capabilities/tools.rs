use super::{DbReply, Reply, Request, Tx, Uuid, Value};
use crate::core::crypto::Encryption;

pub struct Operation<'a> {
    pub run: Uuid,
    pub node: Uuid,
    pub call: Uuid,
    pub agent: i32,
    pub requester: i32,
    pub role: Option<i32>,
    pub name: &'a str,
}

pub enum Outcome {
    Completed(Value),
    ApprovalRequired(Uuid, String),
    Rejected,
}
pub enum Error {
    Storage,
    Denied,
}

pub static INVOKE: Request<
    for<'a, 't> fn((&'a mut Tx<'t>, Operation<'a>, &'a Value, Option<&'a Encryption>))
        -> Reply<'a, Result<(Uuid, Outcome), Error>>,
> = Request::new("process.tool_execution_requested");
pub static CLOSE: Request<
    for<'a, 't> fn((&'a mut Tx<'t>, Uuid, Uuid, bool)) -> DbReply<'a, ()>,
> = Request::new("process.tool_closure_requested");
pub static OWNER: Request<
    for<'a, 't> fn((&'a mut Tx<'t>, i32)) -> Reply<'a, Result<i32, Error>>,
> = Request::new("process.activity_owner_requested");
