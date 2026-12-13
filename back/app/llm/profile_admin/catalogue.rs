//! Discovery only. Reading model metadata does not admit a paid inference.
//! Keep managed principal, assignment and run locks through the catalogue read.
use super::*;
use crate::app::{
    llm::inference_router::{require_llm_api, runtime_required},
    mcp::system,
    services::runtime_grants,
};
use sqlx::{Postgres, Transaction};

pub(in crate::app::llm) async fn scope(
    state: &AppState,
    headers: &HeaderMap,
    key: Option<&str>,
) -> Result<Transaction<'static, Postgres>, ApiError> {
    let invalid_token = || crate::app::llm::inference_router::invalid_token(headers);
    let bearer = key
        .or_else(|| {
            headers
                .get(axum::http::header::AUTHORIZATION)?
                .to_str()
                .ok()?
                .strip_prefix("Bearer ")
        })
        .filter(|value| !value.is_empty())
        .ok_or_else(invalid_token)?;
    let deep = headers.contains_key("x-galaris-deep-context");
    if deep && headers.contains_key("x-galaris-run-context") {
        return Err(runtime_required(headers));
    }
    let name = if deep {
        "x-galaris-deep-context"
    } else {
        "x-galaris-run-context"
    };
    let mut contexts = headers.get_all(name).iter();
    let context = contexts.next();
    if !bearer.starts_with("mcp_") {
        if context.is_some() {
            return Err(runtime_required(headers));
        }
        let actor = Actor::authenticate(state, headers, bearer)
            .await
            .map_err(|error| {
                if error.status() == StatusCode::UNAUTHORIZED {
                    invalid_token()
                } else {
                    error
                }
            })?;
        require_llm_api(state, &actor, headers).await?;
        return Ok(state.pool.begin().await?);
    }
    let unavailable = || runtime_required(headers);
    let credential = context
        .and_then(|v| v.to_str().ok())
        .filter(|s| !s.is_empty() && s.len() <= 1024)
        .ok_or_else(unavailable)?;
    if contexts.next().is_some()
        || headers.get_all("authorization").iter().count()
            + headers.get_all("x-api-key").iter().count()
            != 1
    {
        return Err(unavailable());
    }
    let encryption = state.encryption.as_deref().ok_or_else(unavailable)?;
    let mut tx = state.pool.begin().await?;
    let (agent, token) = system::authenticate(&mut tx, bearer)
        .await?
        .ok_or_else(unavailable)?;
    if deep {
        runtime_grants::runtime_gateway(&mut tx, encryption, credential, agent, token, true)
            .await?
            .ok_or_else(unavailable)?;
    } else {
        runtime_grants::resolve(&mut tx, encryption, credential, agent, token)
            .await?
            .ok_or_else(unavailable)?;
    }
    Ok(tx)
}

pub(in crate::app::llm) async fn models(
    tx: &mut PgConnection,
) -> Result<Vec<(String, Option<String>, Option<i32>, String)>, sqlx::Error> {
    sqlx::query_as(
        "SELECT l.code,l.label,l.context_length,p.name FROM public.llms l JOIN public.llm_providers p
        ON p.id=l.llm_provider_id AND p.deleted_at IS NULL
        WHERE l.deleted_at IS NULL AND l.service_capabilities ? 'chat' ORDER BY l.label,l.id",
    ).fetch_all(tx).await
}
