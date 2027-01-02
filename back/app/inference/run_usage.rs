use crate::{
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

/// Only aggregate physical calls owned by this requester and this page of Deep turns.
pub(crate) async fn deep_usage(
    db: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    requester: i32,
    submissions: &[Uuid],
) -> Result<std::collections::HashMap<Uuid, Value>, sqlx::Error> {
    use super::cost;
    use std::collections::HashMap;

    #[derive(sqlx::FromRow)]
    struct Usage {
        submission: Uuid,
        seconds: f64,
        tokens: i32,
        input_tokens: i32,
        output_tokens: i32,
        #[sqlx(flatten)]
        receipt: cost::CostRow,
    }

    #[derive(Default)]
    struct Turn {
        seconds: f64,
        tokens: i64,
        input: i64,
        output: i64,
        calls: Vec<cost::Call>,
    }

    let rows = sqlx::query_as::<_, Usage>(
        "SELECT deep_submission_id AS submission, id AS call_id, purpose, status, cost,
            inference_cost, cost_estimated, is_subscription, usage->'_galaris_cost' AS evidence,
            CASE WHEN completed_at IS NULL AND status = 'running'
                THEN greatest(0, extract(epoch FROM now() - started_at))::float8 ELSE duration END AS seconds,
            input_tokens, output_tokens, total_tokens AS tokens
         FROM public.llm_calls
         WHERE deep_submission_id = ANY($1) AND requester_user_id = $2 AND deleted_at IS NULL",
    )
    .bind(submissions)
    .bind(requester)
    .fetch_all(&mut **db)
    .await?;
    let mut turns = HashMap::<Uuid, Turn>::new();
    for row in rows {
        let turn = turns.entry(row.submission).or_default();
        turn.seconds += row.seconds;
        turn.tokens += i64::from(row.tokens);
        turn.input += i64::from(row.input_tokens);
        turn.output += i64::from(row.output_tokens);
        if let Some(call) = cost::call(row.receipt) {
            turn.calls.push(call);
        }
    }
    Ok(turns.into_iter().map(|(id, turn)| {
        let summary = cost::summary(&turn.calls.iter().collect::<Vec<_>>());
        // The per-call receipts and provider identifiers stay in the LLM domain.
        (id, serde_json::json!({
            "calls": turn.calls.len(), "seconds": turn.seconds,
            "input_tokens": turn.input, "output_tokens": turn.output, "tokens": turn.tokens,
            "estimated": turn.calls.iter().any(|call| call.inference_quality == "estimated"),
            "subscription": turn.calls.iter().any(|call| call.source == "subscription"),
            "inference_cost": summary["inference_cost"], "cost": summary["total_cost"],
        }))
    }).collect())
}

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
    #[cfg(test)]
    crate::bind_domain_adapters();
    let agent = super::source_requests::ACCOUNTING_AGENT.emit((&mut *tx, &headers)).await.expect("accounting agent bound at startup")?;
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
    result: &mut crate::app::inference::contracts::AIResult,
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
