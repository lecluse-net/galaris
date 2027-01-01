use super::{DbReply, PgPool, Reply, Request, Tx, Uuid, Value};
use crate::core::crypto::Encryption;

pub struct ProcessDraft<'a> {
    pub run: Uuid,
    pub node: Uuid,
    pub agent: i32,
    pub requester: i32,
    pub label: &'a str,
    pub objective: &'a str,
}


#[derive(Debug)]
pub enum LaunchError {
    Conflict,
    NotFound,
    Storage(sqlx::Error),
    Rejected(String),
}

impl From<sqlx::Error> for LaunchError {
    fn from(error: sqlx::Error) -> Self {
        Self::Storage(error)
    }
}

impl From<crate::core::events::Unhandled> for LaunchError {
    fn from(error: crate::core::events::Unhandled) -> Self {
        Self::Storage(super::unavailable(error))
    }
}

type Admission<'a, T> = Reply<'a, Result<T, LaunchError>>;
pub static STATUS: Request<
    for<'a, 't> fn((&'a mut Tx<'t>, Uuid, Uuid, Uuid, i32, i32)) -> DbReply<'a, Option<String>>,
> = Request::new("process.work_status_requested");
pub static STAGE: Request<
    for<'a, 't> fn((&'a mut Tx<'t>, &'a ProcessDraft<'a>)) -> Admission<'a, Uuid>,
> = Request::new("process.work_reservation_requested");
pub static START: Request<
    for<'a, 't> fn((&'a mut Tx<'t>, &'a PgPool, &'a Encryption, &'a ProcessDraft<'a>, Uuid))
        -> Admission<'a, Uuid>,
> = Request::new("process.work_start_requested");
pub static RESUME: Request<
    for<'a, 't> fn((&'a mut Tx<'t>, &'a PgPool, &'a Encryption, Uuid, i32, i32, &'a Value))
        -> Admission<'a, ()>,
> = Request::new("process.work_resume_requested");
pub static STOP: Request<
    for<'a, 't> fn((&'a mut Tx<'t>, Uuid, Uuid, Uuid)) -> Admission<'a, bool>,
> = Request::new("process.work_stop_requested");

pub async fn stop(
    tx: &mut Tx<'_>, work: Uuid, run: Uuid, node: Uuid,
) -> Result<bool, LaunchError> {
    STOP.emit((tx, work, run, node)).await?
}

use crate::app::process::capabilities::CapabilityError;
pub struct ProcessResult {
    pub run: Uuid,
    pub child: Uuid,
    pub label: String,
    pub status: String,
    pub output: Option<Value>,
    pub error: Option<String>,
}
pub static WAIT: Request<
    for<'a, 't> fn((&'a mut Tx<'t>, Uuid, i32, Uuid, &'a str, Option<i64>)) -> Admission<'a, Uuid>,
> = Request::new("process.work_wait_requested");
pub static RESOLVE: Request<
    for<'a, 't> fn((&'a mut Tx<'t>, ProcessResult)) -> DbReply<'a, ()>,
> = Request::new("process.work_resolution_requested");
pub static ORIGIN: Request<
    for<'a, 't> fn((&'a mut Tx<'t>, i32, Option<i32>, Uuid, i32, bool)) -> DbReply<'a, bool>,
> = Request::new("process.work_origin_requested");
pub static INSPECT: Request<
    for<'a> fn((&'a mut sqlx::PgConnection, &'a [Uuid])) -> DbReply<'a, std::collections::HashMap<Uuid, Value>>,
> = Request::new("process.work_details_requested");
pub static QUESTION: Request<
    for<'a, 't> fn((&'a mut Tx<'t>, Uuid, i32, Uuid)) -> Reply<'a, Result<(), CapabilityError>>,
> = Request::new("process.work_input_requested");
pub static ANSWER: Request<
    for<'a, 't> fn((&'a mut Tx<'t>, Uuid, i32, Uuid, &'a str, &'a Value)) -> Reply<'a, Result<(), CapabilityError>>,
> = Request::new("process.work_input_received");

pub static ACTIVITY_RUNS: Request<
    for<'a> fn((&'a PgPool, &'a [Uuid])) -> DbReply<'a, Vec<Uuid>>,
> = Request::new("process.activity_runs_requested");

pub struct RoomLinks {
    pub rounds: Vec<Uuid>,
    pub works: Vec<Uuid>,
}

pub static ROOM_LINKS: Request<
    for<'a> fn((&'a mut sqlx::PgConnection, Uuid, Uuid)) -> DbReply<'a, RoomLinks>,
> = Request::new("process.room_links_requested");

#[derive(sqlx::FromRow)]
pub struct Assignment {
    pub launcher: i32,
    pub source: Option<Uuid>,
    pub run: String,
    pub node: String,
    pub question: Option<Value>,
    pub requester: Option<i32>,
    pub native: bool,
}
pub static ASSIGNMENT: Request<
    for<'a,'t> fn((&'a mut Tx<'t>, Uuid, i32)) -> DbReply<'a, Option<Assignment>>,
> = Request::new("process.activity_assignment_requested");
pub static RESPONDENT: Request<
    for<'a,'t> fn((&'a mut Tx<'t>, Uuid, Uuid, Uuid, i32, Option<Uuid>)) -> DbReply<'a, Option<i32>>,
> = Request::new("process.activity_respondent_requested");
pub static REMINDER: Request<
    for<'a,'t> fn((&'a mut Tx<'t>, Uuid, Uuid, i32, i32)) -> DbReply<'a, bool>,
> = Request::new("process.activity_reminder_requested");
