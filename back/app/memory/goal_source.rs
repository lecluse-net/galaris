//! Operations on the Goal and its reports in the projection transaction.
use crate::core::events::Reply;
use serde_json::Value;
use sqlx::PgConnection;
use std::sync::OnceLock;
use uuid::Uuid;

type Query<'a, T> = Reply<'a, Result<T, sqlx::Error>>;
type Detail = (i32, Option<Uuid>, bool, Value);
type Report = (Uuid, Option<Uuid>, Value);

pub(crate) struct GoalSource {
    pub detail: for<'a> fn(&'a mut PgConnection, Uuid) -> Query<'a, Option<Detail>>,
    pub attach: for<'a> fn(&'a mut PgConnection, Uuid, Option<Uuid>) -> Query<'a, ()>,
    pub cycle_ids: for<'a> fn(&'a mut PgConnection, Uuid) -> Query<'a, Vec<Uuid>>,
    pub outside: for<'a> fn(&'a mut PgConnection, Uuid, &'a [Uuid]) -> Query<'a, Vec<(Uuid, Uuid)>>,
    pub cycles: for<'a> fn(&'a mut PgConnection, Uuid, &'a [Uuid], i32) -> Query<'a, Vec<Report>>,
    pub attach_cycles: for<'a> fn(&'a mut PgConnection, Uuid, &'a [(Uuid, Uuid)]) -> Query<'a, ()>,
    pub cycle_batch_size: usize,
}

pub(crate) static GOALS: OnceLock<GoalSource> = OnceLock::new();
