//! Browser search access is tied to the selected account.
use super::*;
pub(crate) use crate::app::browser::search::{Plan, schema};
#[cfg(test)]
pub(crate) use crate::app::browser::search::with_test_endpoint;

pub(crate) const SEARCH_WEB: Tool = Tool {
    name: "search_web",
    description: "Search the web through the local SearXNG engine.",
    default: State::Ask,
    conversation: true,
};

type Tx<'a> = Transaction<'a, Postgres>;

pub(crate) async fn account(
    tx: &mut Tx<'_>,
    agent: i32,
    expected: State,
) -> Result<(i32, i32), InferenceError> {
    if !matches!(expected, State::Enabled | State::Ask) {
        return Err(InferenceError::Forbidden);
    }
    lock_internal_execute(tx).await?;
    lock_active_manager(tx, agent).await?;
    let (service, connection) = lock_native_account(tx, agent, "browser").await?;
    if policy(tx, service, connection, SEARCH_WEB.capability())
        .await?
        .effective_state
        != expected
    {
        return Err(InferenceError::Forbidden);
    }
    Ok((service, connection))
}

pub(crate) async fn enabled(tx: &mut Tx<'_>, agent: i32) -> Result<(i32, i32), InferenceError> {
    account(tx, agent, State::Enabled).await
}
