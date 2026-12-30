//! Detailed recall for Memory extraction evaluations. Only ordinary Memory
//! items are eligible. Public search federation and LLM access writes are
//! intentionally absent from this path.
use super::browse::{self, RecallKind, RecallOptions};
use crate::core::{
    http::{ApiError, AppState},
    params,
    user::Actor,
};
use axum::http::HeaderMap;
use serde_json::{Value, json};
use uuid::Uuid;

pub(crate) async fn lab_recall(
    state: &AppState,
    actor: &Actor,
    headers: &HeaderMap,
    agent: i32,
    contact: Option<Uuid>,
    topic_item: Option<Uuid>,
    query: &str,
) -> Result<Vec<Value>, ApiError> {
    const SETTING: &str = "MEMORY_RECALL_CANDIDATE_LIMIT";
    let stored = params::stored_value(&state.pool, SETTING).await?;
    let candidates = params::normalized_runtime_value(SETTING, stored.as_deref())
        .and_then(|value| value.parse::<i64>().ok())
        .ok_or_else(ApiError::internal)?;
    let input = browse::recall_input(json!({
        "agent_id":agent,
        "query":query,
        "limit":candidates,
        "memory_role":"ordinary",
        "contact_item_id":contact,
        "topic_item_id":topic_item,
    }))
    .ok_or_else(ApiError::internal)?;
    let options = RecallOptions {
        semantic: None,
        candidates,
        kind: RecallKind::Lab,
    };
    browse::recall(state, None, actor, headers, input, options).await
}

#[cfg(test)]
#[path = "tests/lab_recall/mod.rs"]
mod tests;
