//! Interactive MCP requests have no durable Work approval. Only enabled,
//! unambiguous accounts can issue this read through a direct agent session.
use super::*;

pub(in crate::app::mcp) struct Pending {
    pub(in crate::app::mcp) account: (i32, i32),
    pub(in crate::app::mcp) plan: caps::search::Plan,
}

pub(in crate::app::mcp) async fn account(
    tx: &mut Transaction<'_, Postgres>,
    principal: &Principal,
) -> Result<Option<(i32, i32)>, ApiError> {
    if !principal.internal_driver || principal.managed || principal.task.is_some() {
        return Ok(None);
    }
    match caps::search::enabled(tx, principal.agent_id).await {
        Ok(account) => Ok(Some(account)),
        Err(InferenceError::Storage) => Err(ApiError::internal()),
        Err(_) => Ok(None),
    }
}

pub(super) async fn prepare(
    tx: &mut Transaction<'_, Postgres>,
    principal: &Principal,
    params: &Value,
) -> Result<Dispatch, ApiError> {
    let Some(account) = account(tx, principal).await? else {
        return Ok(Dispatch::Complete(tool_error(NOT_AVAILABLE)));
    };
    let invalid = || Dispatch::Complete(invalid_call(&caps::search::schema(), params));
    let Some(arguments) = call_arguments(params, &caps::search::schema()) else {
        return Ok(invalid());
    };
    let locale = if principal.french { "fr" } else { "en" };
    match caps::search::Plan::for_language(tx, locale, &Value::Object(arguments)).await {
        Ok(plan) => Ok(Dispatch::SearchWeb(Box::new(Pending { account, plan }))),
        Err(crate::app::browser::BrowserError::Storage) => Err(ApiError::internal()),
        Err(_) => Ok(invalid()),
    }
}
