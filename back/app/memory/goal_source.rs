//! Operations on the Goal in the projection transaction.
use crate::core::events::Reply;
use serde_json::Value;
use sqlx::PgConnection;
use std::sync::OnceLock;
use uuid::Uuid;

type Query<'a, T> = Reply<'a, Result<T, sqlx::Error>>;
type Detail = (i32, Option<Uuid>, bool, Value);

pub(crate) struct GoalSource {
    pub active: &'static str,
    pub detail: for<'a> fn(&'a mut PgConnection, Uuid) -> Query<'a, Option<Detail>>,
    pub attach: for<'a> fn(&'a mut PgConnection, Uuid, Option<Uuid>) -> Query<'a, ()>,
}

pub(crate) static GOALS: OnceLock<GoalSource> = OnceLock::new();

pub(super) fn source() -> &'static GoalSource {
    #[cfg(test)]
    crate::bind_goal_source();
    GOALS.get().expect("Goal source bound at startup")
}

/// Only server-bound static relations enter SQL. Values remain bind parameters.
pub(super) fn statement(template: &'static str) -> String {
    template.replace("/* active goals */", source().active)
}
