//! Goal review and referrer permissions.
use super::mcp::review::ReviewOperation;
use crate::{app::{tools::{State, Tool}, inference::contracts::InferenceError}, core::events::Reply};
use sqlx::{Postgres, Transaction};
use std::sync::OnceLock;

type Tx<'a> = Transaction<'a, Postgres>;
type Grant<'a, T> = Reply<'a, Result<T, InferenceError>>;

pub(crate) struct Access {
    pub owners: for<'a> fn(&'a mut Tx<'_>, i32) -> Grant<'a, Option<Vec<i32>>>,
    pub review: for<'a> fn(&'a mut Tx<'_>, i32, &'a [&'static Tool]) -> Grant<'a, (i32, i32)>,
    pub referrer: for<'a> fn(&'a mut Tx<'_>, i32) -> Grant<'a, (i32, i32)>,
}

pub(crate) static ACCESS: OnceLock<Access> = OnceLock::new();

pub(super) fn access() -> &'static Access {
    #[cfg(test)]
    crate::modules::bind_tool_access();
    ACCESS.get().expect("goal access bound at startup")
}

pub(crate) const ASK_REFERRER: Tool = Tool {
    name: "goal_ask_referrer",
    description: "Ask the current Goal's configured human referrer a single question. Use only if an answer is required. Ask once, with this tool alone. The cycle waits for a private reply.",
    default: State::Enabled,
    conversation: false,
};

impl ReviewOperation {
    pub(crate) async fn account(
        self,
        tx: &mut Tx<'_>,
        agent: i32,
    ) -> Result<(i32, i32), InferenceError> {
        Self::require(tx, agent, &[self.tool()]).await
    }

    pub(crate) async fn cycle_account(
        tx: &mut Tx<'_>,
        agent: i32,
    ) -> Result<(i32, i32), InferenceError> {
        Self::require(tx, agent, &[Self::Evidence.tool(), Self::Record.tool()]).await
    }

    async fn require(
        tx: &mut Tx<'_>,
        agent: i32,
        tools: &[&'static Tool],
    ) -> Result<(i32, i32), InferenceError> {
        (access().review)(tx, agent, tools).await
    }
}
