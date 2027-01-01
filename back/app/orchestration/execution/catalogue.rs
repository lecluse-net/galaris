//! High-level selection for native agent execution. The driver receives only
//! the resulting declarations. No conversation or run can add to shared state.
use super::{Encryption, PgPool, Tx};
use crate::app::{
    inference::contracts::InferenceError,
    mcp::native::{self, Context, Definition, desktop},
    tools::{Destination, Tools},
};

pub(crate) fn service<'a>(pool: &'a PgPool, context: &Context) -> Tools<'a> {
    let (agent, destination) = match context {
        Context::Conversation { claim, .. } => (claim.agent_id, Destination::Chat),
        Context::Deep { claim, .. } => (claim.agent_id, Destination::Chat),
        Context::Work { claim, .. } => (claim.agent_id, Destination::Work),
    };
    Tools { sources: &crate::modules::TOOL_SOURCES, pool, agent, destination }
}

pub(crate) async fn prepare(
    pool: &PgPool,
    tx: &mut Tx<'_>,
    context: &Context,
    key: &Encryption,
    desktop_model: Option<i32>,
) -> Result<Vec<Definition>, InferenceError> {
    let service = service(pool, context);
    let mut list = native::execution_catalogue(Some(service), tx, context, Some(key)).await?;
    append_vnc(tx, context, key, desktop_model, &mut list).await?;
    Ok(list)
}

// An absent grant is the default. Carry the grant itself so that a caller
// cannot enable screen access by passing an unverified boolean.
pub(crate) async fn append_vnc(
    tx: &mut Tx<'_>, context: &Context, key: &Encryption, model: Option<i32>,
    list: &mut Vec<Definition>,
) -> Result<(), InferenceError> {
    if let (Context::Conversation { .. }, Some(model)) = (context, model)
        && let Some(grant) = desktop::authorized(tx, context, key, model).await?
    {
        desktop::extend(context, &grant, list)?;
    }
    Ok(())
}
