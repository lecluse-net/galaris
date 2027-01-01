use super::*;
pub(crate) use crate::app::goal::mcp::review::ReviewOperation;
impl ReviewOperation {
    pub(crate) async fn account(
        self,
        tx: &mut Transaction<'_, Postgres>,
        agent: i32,
    ) -> Result<(i32, i32), InferenceError> {
        Self::require(tx, agent, &[self.tool()]).await
    }

    pub(crate) async fn cycle_account(
        tx: &mut Transaction<'_, Postgres>,
        agent: i32,
    ) -> Result<(i32, i32), InferenceError> {
        Self::require(tx, agent, &[Self::Evidence.tool(), Self::Record.tool()]).await
    }

    async fn require(
        tx: &mut Transaction<'_, Postgres>,
        agent: i32,
        tools: &[&Tool],
    ) -> Result<(i32, i32), InferenceError> {
        lock_active_manager(tx, agent).await?;
        lock_internal_execute(tx).await?;
        let (service, connection) = lock_native_account(tx, agent, "goal").await?;
        require_all(tx, service, connection, tools).await?;
        Ok((service, connection))
    }
}

pub(crate) const ASK_REFERRER: Tool = Tool {
    name: "goal_ask_referrer",
    description: "Ask the current Goal's configured human referrer a single question. Use only if an answer is required. Ask once, with this tool alone. The cycle waits for a private reply.",
    default: State::Enabled,
    conversation: false,
};
pub(crate) async fn referrer_account(
    tx: &mut Transaction<'_, Postgres>,
    agent: i32,
) -> Result<(i32, i32), InferenceError> {
    lock_active_manager(tx, agent).await?;
    lock_internal_execute(tx).await?;
    let (service, connection) = lock_native_account(tx, agent, "goal").await?;
    require_enabled(tx, service, connection, &ASK_REFERRER).await?;
    Ok((service, connection))
}
