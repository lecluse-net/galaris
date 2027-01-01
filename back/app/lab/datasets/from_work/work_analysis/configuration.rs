use super::*;
use crate::{
    app::{harnesses, services::inventory_router::agent_tools},
    core::params,
};

const RUNTIME: &[&str] = &[
    "WORK_ACTION_MAX_ATTEMPTS",
    "WORK_NETWORK_MAX_ATTEMPTS",
    "WORK_ACTION_TIMEOUT_SECONDS",
    "WORK_TOOL_TIMEOUT_SECONDS",
    "WORK_PLAN_MAX_DEPTH",
    "WORK_PLAN_MAX_LEAVES",
    "WORK_AGENT_MAX_REQUESTS",
    "WORK_AGENT_MAX_TOOL_CALLS",
    "WORK_ASK_AGENT_TIMEOUT_SECONDS",
    "WORK_ASK_AGENT_MAX_ROUNDS",
];

pub(super) async fn read(
    tx: &mut Transaction<'_, Postgres>,
    state: &AppState,
    agent: &Value,
) -> Result<Value, ApiError> {
    let stored = params::lock_stored_values(tx, RUNTIME).await?;
    let mut runtime = json!({});
    for &name in RUNTIME {
        let value =
            params::normalized_runtime_value(name, stored.get(name).and_then(Option::as_deref))
                .ok_or_else(ApiError::internal)?;
        runtime[name] = serde_json::from_str(&value).map_err(|_| ApiError::internal())?;
    }
    let mut payload = json!({"current_work_runtime_settings":runtime,
        "active_skills":[],"available_tools":[],"agent_configuration":null});
    let Some(id) = agent["id"].as_i64().and_then(|v| i32::try_from(v).ok()) else {
        return Ok(payload);
    };
    let default = crate::app::llm::profile_selection::current_profile_id(tx).await?;
    let mut config = crate::app::llm::profile_selection::lock_analysis_profile(tx, id, default).await?;
    for field in ["id", "code", "name", "driver"] {
        config[field] = agent[field].clone();
    }
    let driver = agent["driver"].as_str().unwrap_or("internal");
    let status = harnesses::driver_catalogue(state)
        .into_iter()
        .find(|d| d.name == driver);
    config["driver_status"] = status.as_ref().map_or(Value::Null, |d| {
        json!({"declared":true,"enabled":d.enabled,"configured":d.configured,"ready":d.ready,"reason":d.reason})
    });
    config["static_pipeline_policy"] = json!({"use_planner":status.is_some_and(|d| d.use_planner)});
    let (tools, capabilities) = agent_tools::local_catalog(tx, state, id, driver).await?;
    config["tool_profile"] = json!({
        "voice_calling":capabilities.contains("voice_calling"),
        "file_tools":capabilities.contains("file_tools"),
        "console_execution":capabilities.contains("console_execution")
    });
    let documentation = tools.iter().any(|group| {
        group["active"] == true
            && group["mcp_tools"].as_array().is_some_and(|entries| {
                entries
                    .iter()
                    .any(|tool| tool["name"] == "documentation_catalog" && tool["enabled"] == true)
            })
    });
    let skills = (crate::modules::TOOL_SOURCES.active_shared_codes)(tx, id, documentation).await?;
    payload["agent_configuration"] = config;
    payload["available_tools"] = Value::Array(tools);
    payload["active_skills"] = json!(skills);
    Ok(payload)
}
