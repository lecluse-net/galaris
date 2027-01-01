//! Browser tools run only in a Work with a live Browser connection.
use super::*;
pub(crate) use crate::app::browser::tools::schema;

pub(crate) static TOOLS: std::sync::LazyLock<Vec<Tool>> = std::sync::LazyLock::new(|| {
    crate::app::browser::tools::TOOLS.into_iter().map(|(name, description, default)| Tool {
        name, description, default, conversation: false,
    }).collect()
});

pub(crate) async fn account(
    tx: &mut Transaction<'_, Postgres>,
    agent: i32,
    tool: &Tool,
) -> Result<(i32, i32), InferenceError> {
    lock_internal_execute(tx).await?;
    lock_active_manager(tx, agent).await?;
    let (service, connection) = lock_native_account(tx, agent, "browser").await?;
    require_enabled(tx, service, connection, tool).await?;
    Ok((service, connection))
}

pub(crate) fn approvals() -> impl Iterator<Item = &'static Tool> {
    TOOLS.iter().filter(|tool| tool.name != "browser_close")
}

pub(crate) async fn ask(
    tx: &mut Transaction<'_, Postgres>,
    agent: i32,
    tool: &Tool,
) -> Result<(i32, i32), InferenceError> {
    lock_internal_execute(tx).await?;
    lock_active_manager(tx, agent).await?;
    let (service, connection) = lock_native_account(tx, agent, "browser").await?;
    if policy(tx, service, connection, tool.capability())
        .await?
        .effective_state
        != State::Ask
    {
        return Err(InferenceError::Forbidden);
    }
    Ok((service, connection))
}
