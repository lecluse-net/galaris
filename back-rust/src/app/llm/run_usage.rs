use crate::{
    app::mcp,
    core::{
        authorize,
        http::{ApiError, AppState},
        user::Actor,
    },
};
use axum::{
    Json, Router,
    extract::{Path, State},
    http::{HeaderMap, StatusCode},
    routing::get,
};
use serde_json::Value;
use uuid::Uuid;

pub(crate) fn routes() -> Router<AppState> {
    Router::new().route("/api/llm/openai/runs/{id}/usage", get(usage))
}

async fn usage(
    State(state): State<AppState>,
    headers: HeaderMap,
    actor: Result<Actor, ApiError>,
    Path(id): Path<Uuid>,
) -> Result<Json<Value>, ApiError> {
    let mut tx = state.pool.begin().await?;
    let agent = mcp::accounting_agent(&mut tx, &headers).await?;
    if agent.is_none() {
        let actor = actor?;
        if !authorize::lock_any(&mut tx, actor.user.id, actor.role_id, &["LLM_API_ACCESS"]).await? {
            return Err(ApiError::new(
                StatusCode::FORBIDDEN,
                "Missing privilege: ['LLM_API_ACCESS']",
            ));
        }
    }
    let (foreign, usage) = aggregate(&mut tx, id, agent).await?;
    if foreign {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "The agent run belongs to another runtime.",
        ));
    }
    tx.commit().await?;
    Ok(Json(usage))
}

async fn aggregate(
    db: &mut sqlx::PgConnection,
    id: Uuid,
    agent: Option<i32>,
) -> Result<(bool, Value), sqlx::Error> {
    sqlx::query_as(include_str!("run_usage.sql"))
        .bind(id)
        .bind(agent)
        .fetch_one(db)
        .await
}

/// Gateway billing is already journaled per physical call, including calls
/// before a lease takeover. Replace the projection without billing it again.
pub(crate) async fn apply_gateway_usage(
    db: &mut sqlx::PgConnection,
    id: Uuid,
    agent: i32,
    result: &mut crate::app::harness::contracts::AIResult,
) -> Result<bool, sqlx::Error> {
    let (foreign, usage) = aggregate(db, id, Some(agent)).await?;
    if foreign {
        return Ok(false);
    }
    if usage["requests"].as_u64().unwrap_or(0) > 0 {
        result.usage =
            serde_json::from_value(usage.clone()).map_err(|e| sqlx::Error::Decode(Box::new(e)))?;
        result.cost = result.usage.cost;
        result
            .metadata
            .insert("usage_source".into(), Value::from("galaris_llm_calls"));
        result
            .metadata
            .insert("inference_cost".into(), usage["inference_cost"].clone());
    }
    Ok(true)
}
