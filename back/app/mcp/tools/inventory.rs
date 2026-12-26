use super::*;
use crate::app::services::discovery;

pub(in crate::app::mcp) fn definition() -> Value {
    json!({"name":caps::SERVICES_LIST.name,"description":caps::SERVICES_LIST.description,
        "inputSchema":{"type":"object","properties":{},"additionalProperties":false},
        "outputSchema":{"type":"object","required":["result"],"properties":{"result":{"type":"string"}},"x-fastmcp-wrap-result":true},
        "annotations":{"readOnlyHint":true,"destructiveHint":false,"idempotentHint":true}})
}

pub(in crate::app::mcp) async fn admit(
    tx: &mut Transaction<'_, Postgres>,
    principal: &Principal,
) -> Result<Option<(i32, i32)>, ApiError> {
    if !principal.internal_driver {
        return Ok(None);
    }
    match discovery::admit(tx, principal.agent_id).await {
        Ok(account) => Ok(Some(account)),
        Err(InferenceError::Forbidden | InferenceError::Unavailable(_)) => Ok(None),
        Err(_) => Err(ApiError::internal()),
    }
}

pub(in crate::app::mcp) async fn present(
    tx: &mut Transaction<'_, Postgres>,
    principal: &Principal,
    params: &Value,
    key: Option<&Encryption>,
    external: &[(i32, Value)],
) -> Result<Value, ApiError> {
    let Some(mut args) = call_arguments(params, &definition()["inputSchema"]) else {
        return Ok(invalid_call(&definition()["inputSchema"], params));
    };
    let warning = remove_extra_arguments(
        &mut args,
        &definition()["inputSchema"],
        caps::SERVICES_LIST.name,
    );
    let native = list(tx, principal, key).await?;
    let entries: Vec<_> = native
        .iter()
        .map(|d| (None, d))
        .chain(
            external
                .iter()
                .map(|(connection, d)| (Some(*connection), d)),
        )
        .filter_map(|(connection, d)| {
            Some(discovery::Entry {
                name: d["name"].as_str()?,
                description: d["description"].as_str()?,
                connection,
            })
        })
        .collect();
    match discovery::render(tx, principal.agent_id, &entries, principal.french).await {
        Ok(page) => Ok(wrap_result(Value::String(page), false, warning)),
        Err(InferenceError::Unavailable(message)) => Ok(tool_error(message)),
        Err(_) => Err(ApiError::internal()),
    }
}
