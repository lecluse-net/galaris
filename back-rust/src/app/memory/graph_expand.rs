//! Expand a visible item or a private conversation, one page of edges at a time.
#[cfg(test)]
mod tests;

use axum::{
    Extension, Json, Router,
    extract::{State, rejection::JsonRejection},
    http::{HeaderMap, StatusCode},
    routing::post,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use uuid::Uuid;

use super::graph_roots::{self, Cursor};
use crate::{
    app::documentation::Snapshots,
    core::{
        http::{ApiError, AppState},
        user::Actor,
    },
};

pub(super) fn routes() -> Router<AppState> {
    Router::new().route("/api/memory/graph/expand", post(expand))
}

#[derive(Deserialize, Serialize)]
struct Expand {
    agent_id: i32,
    item_id: Uuid,
    #[serde(default)]
    children_only: bool,
    #[serde(default)]
    include_saved_positions: bool,
    #[serde(default)]
    query: String,
    topic_item_id: Option<Uuid>,
    contact_item_id: Option<Uuid>,
    #[serde(default = "page_size")]
    limit: i32,
    cursor: Option<Cursor>,
    #[serde(default)]
    known_item_ids: Vec<Uuid>,
}

fn page_size() -> i32 {
    40
}

async fn expand(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    docs: Option<Extension<Snapshots>>,
    input: Result<Json<Expand>, JsonRejection>,
) -> Result<Json<Value>, ApiError> {
    let invalid = || ApiError::new(StatusCode::UNPROCESSABLE_ENTITY, "Invalid graph expansion.");
    let Json(input) = input.map_err(|_| invalid())?;
    if input.agent_id <= 0
        || !(1..=500).contains(&input.limit)
        || input.query.chars().count() > 4000
        || input.known_item_ids.len() > 3000
        || input
            .cursor
            .as_ref()
            .is_some_and(|cursor| match cursor.role_rank {
                Some(rank) => !(0..=3).contains(&rank),
                None => input.children_only,
            })
    {
        return Err(invalid());
    }
    graph_roots::page(
        state,
        actor,
        headers,
        docs,
        json!(input),
        include_str!("graph_expand/selection.sql"),
        Some(input.item_id),
    )
    .await
}
