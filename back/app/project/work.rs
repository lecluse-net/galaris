//! Requests on the caller's transaction. Linking a previous Work never launches it.
use super::{Caller, PgConnection, Uuid, Value};
use crate::{
    app::inference::contracts::InferenceError,
    core::{events::{Reply, Request}, http::ApiError},
};

pub(crate) struct Scope {
    pub user: Option<i32>,
    pub agent: Option<i32>,
    pub task: i32,
    pub allowed: bool,
    pub global: bool,
}

impl Scope {
    fn new(caller: &Caller, task: i32, allowed: bool) -> Self {
        Self { user: caller.user, agent: caller.agent, task, allowed, global: caller.global }
    }
}

pub(crate) struct Launch {
    pub task: i32,
    pub work: Uuid,
    pub user: i32,
    pub role: Option<i32>,
}

type Start = for<'a> fn((&'a mut PgConnection, Launch)) -> Reply<'a, Result<(), sqlx::Error>>;
type Link = for<'a> fn((&'a mut PgConnection, Scope, Uuid)) -> Reply<'a, Result<(), ApiError>>;
type Report = for<'a> fn((&'a mut PgConnection, Scope)) -> Reply<'a, Result<Value, ApiError>>;
type Verify = for<'a> fn((&'a mut PgConnection, i32, i32, &'a [Uuid]))
    -> Reply<'a, Result<(), InferenceError>>;

pub(crate) static LAUNCH: Request<Start> = Request::new("project.launch_work");
pub(crate) static ATTACH: Request<Link> = Request::new("project.attach_work");
pub(crate) static REPORT: Request<Report> = Request::new("project.work_report");
pub(crate) static AUTHORIZE_REPORT: Request<Verify> = Request::new("project.authorize_work_report");

pub(crate) async fn launch(db: &mut PgConnection, request: Launch) -> Result<(), sqlx::Error> {
    #[cfg(test)]
    crate::bind_domain_adapters();
    LAUNCH.emit((db, request)).await.map_err(|error| sqlx::Error::Protocol(error.to_string()))?
}

pub(super) async fn attach(
    db: &mut PgConnection, caller: &Caller, task: i32, work: Uuid,
) -> Result<(), ApiError> {
    #[cfg(test)]
    crate::bind_domain_adapters();
    ATTACH.emit((db, Scope::new(caller, task, caller.work_edit), work))
        .await.map_err(|_| ApiError::internal())?
}

pub(super) async fn report(db: &mut PgConnection, caller: &Caller, task: i32) -> Result<Value, ApiError> {
    #[cfg(test)]
    crate::bind_domain_adapters();
    REPORT.emit((db, Scope::new(caller, task, caller.work_read)))
        .await.map_err(|_| ApiError::internal())?
}

pub(super) async fn authorize_project_report(
    db: &mut PgConnection, agent: i32, task: i32, ids: &[Uuid],
) -> Result<(), InferenceError> {
    #[cfg(test)]
    crate::bind_domain_adapters();
    AUTHORIZE_REPORT.emit((db, agent, task, ids)).await.map_err(|_| InferenceError::Storage)?
}
