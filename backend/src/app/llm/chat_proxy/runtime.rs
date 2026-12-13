//! A managed caller may confirm its execution identity, never choose it.
use super::*;
use crate::app::{
    mcp::system,
    services::runtime_grants::{self, GatewaySource, RuntimeGateway},
};

pub(super) fn claimed(headers: &HeaderMap) -> bool {
    headers.contains_key("x-galaris-run-context") || headers.contains_key("x-galaris-deep-context")
}

pub(super) async fn authenticate(
    state: &AppState,
    headers: &HeaderMap,
) -> Result<RuntimeGateway, ApiError> {
    let denied = || runtime_required(headers);
    if headers.get_all(header::AUTHORIZATION).iter().count() != 1
        || headers.contains_key("x-api-key")
    {
        return Err(denied());
    }
    let bearer = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .ok_or_else(denied)?;
    resolve(state, headers, bearer).await
}

pub(super) async fn authenticate_messages(
    state: &AppState,
    headers: &HeaderMap,
) -> Result<RuntimeGateway, ApiError> {
    if !headers.contains_key("x-api-key") {
        return authenticate(state, headers).await;
    }
    if headers.contains_key(header::AUTHORIZATION)
        || headers.get_all("x-api-key").iter().count() != 1
    {
        return Err(runtime_required(headers));
    }
    let token = anthropic::token(headers).ok_or_else(|| runtime_required(headers))?;
    resolve(state, headers, token).await
}

async fn resolve(
    state: &AppState,
    headers: &HeaderMap,
    bearer: &str,
) -> Result<RuntimeGateway, ApiError> {
    let denied = || runtime_required(headers);
    let deep = headers.contains_key("x-galaris-deep-context");
    let name = if deep {
        "x-galaris-deep-context"
    } else {
        "x-galaris-run-context"
    };
    if !bearer.starts_with("mcp_")
        || headers.get_all(name).iter().count() != 1
        || deep && headers.contains_key("x-galaris-run-context")
    {
        return Err(denied());
    }
    let credential = headers
        .get(name)
        .and_then(|v| v.to_str().ok())
        .filter(|v| !v.is_empty() && v.len() <= 1024)
        .ok_or_else(denied)?;
    let key = state.encryption.as_deref().ok_or_else(denied)?;
    let mut tx = state.pool.begin().await?;
    let (agent, token) = system::authenticate(&mut tx, bearer)
        .await?
        .ok_or_else(denied)?;
    let binding = runtime_grants::runtime_gateway(&mut tx, key, credential, agent, token, deep)
        .await?
        .ok_or_else(denied)?;
    tx.commit().await?;
    Ok(binding)
}

pub(super) fn check_identity(
    gateway: &RuntimeGateway,
    headers: &mut HeaderMap,
    body: &mut Map<String, Value>,
) -> Result<(), ApiError> {
    headers.remove("x-galaris-run-context");
    headers.remove("x-galaris-deep-context");
    let mut agents = headers.get_all("x-galaris-agent-id").iter();
    if agents
        .next()
        .is_some_and(|v| v.to_str().ok().and_then(|s| s.parse::<i32>().ok()) != Some(gateway.agent))
        || agents.next().is_some()
        || body
            .remove("galaris_agent_id")
            .is_some_and(|v| v.as_i64() != Some(i64::from(gateway.agent)))
    {
        return Err(runtime_required(headers));
    }
    headers.remove("x-galaris-agent-id");
    let fields = match gateway.source {
        GatewaySource::Work { work, attempt } => [
            ("agent_run_id", gateway.run),
            ("work_id", work),
            ("work_attempt_id", attempt),
        ],
        GatewaySource::Deep { session } => [
            ("deep_session_id", session),
            ("deep_submission_id", gateway.run),
            ("deep_session", session),
        ],
    };
    for (field, id) in fields {
        let header = format!("x-galaris-{}", field.replace('_', "-"));
        let mut values = headers.get_all(header.as_str()).iter();
        if values
            .next()
            .is_some_and(|v| v.to_str().ok().and_then(|s| Uuid::parse_str(s).ok()) != Some(id))
            || values.next().is_some()
            || body
                .remove(&format!("galaris_{field}"))
                .is_some_and(|v| v.as_str().and_then(|s| Uuid::parse_str(s).ok()) != Some(id))
        {
            return Err(runtime_required(headers));
        }
        headers.remove(header.as_str());
    }
    if body.get("model").and_then(Value::as_str) != Some(gateway.model.as_str())
        || body.contains_key("galaris_llm_id")
        || body
            .get("galaris_model_code")
            .is_some_and(|code| code.as_str() != Some(gateway.model.as_str()))
        || headers
            .get_all("x-galaris-model-code")
            .iter()
            .any(|v| v.to_str().ok() != Some(gateway.model.as_str()))
    {
        return Err(runtime_required(headers));
    }
    Ok(())
}
