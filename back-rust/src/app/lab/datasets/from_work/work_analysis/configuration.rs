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
    let default = llm::profile_selection::current_profile_id(tx).await?;
    let mut config = sqlx::query_scalar::<_, Value>(
        "SELECT jsonb_build_object('personality',a.personality,'job_title',a.job_title,
           'job_description',a.job_description,
           'standard_model',CASE WHEN s.id IS NOT NULL THEN jsonb_build_object('id',s.id,'label',s.label,'model',s.llm_name) END,
           'high_model',CASE WHEN h.id IS NOT NULL THEN jsonb_build_object('id',h.id,'label',h.label,'model',h.llm_name) END)
         FROM agents a LEFT JOIN llm_profiles p ON p.id=coalesce(a.profile_id,$2)
         LEFT JOIN llms s ON s.id=p.text_standard_llm_id
         LEFT JOIN llms h ON h.id=coalesce(p.text_high_llm_id,p.text_standard_llm_id)
         WHERE a.id=$1 AND a.deleted_at IS NULL FOR SHARE OF a",
    )
    .bind(id)
    .bind(default)
    .fetch_one(&mut **tx)
    .await?;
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
    let capabilities = harnesses::configuration::python_capabilities(tx, driver)
        .await
        .map_err(|_| ApiError::internal())?;
    config["tool_profile"] = json!({
        "voice_calling":capabilities.contains("voice_calling"),
        "file_tools":capabilities.contains("file_tools"),
        "console_execution":capabilities.contains("console_execution")
    });
    let tools = agent_tools::local_catalog(tx, state, id, driver).await?;
    let documentation = tools.iter().any(|group| {
        group["active"] == true
            && group["mcp_tools"].as_array().is_some_and(|entries| {
                entries
                    .iter()
                    .any(|tool| tool["name"] == "documentation_catalog" && tool["enabled"] == true)
            })
    });
    let skills = sqlx::query_scalar::<_, String>(
        "SELECT s.code FROM skills s
         LEFT JOIN agent_skill_categories c ON c.category_id=s.category_id AND c.agent_id=$1
         LEFT JOIN agent_skills a ON a.skill_id=s.id AND a.agent_id=$1
         WHERE s.owner_agent_id IS NULL AND s.enabled AND s.deleted_at IS NULL
           AND coalesce(a.active,c.active,s.global_enabled)
           AND ($2 OR s.code<>'galaris-knowledge') ORDER BY s.code",
    )
    .bind(id)
    .bind(documentation)
    .fetch_all(&mut **tx)
    .await?;
    payload["agent_configuration"] = config;
    payload["available_tools"] = Value::Array(tools);
    payload["active_skills"] = json!(skills);
    Ok(payload)
}
