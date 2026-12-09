//! Exact owned references on the existing ranked Memory API. The rest of
//! the Python search remains unported by this standalone Rust backend.

use std::collections::BTreeMap;

use axum::{
    Json, Router,
    extract::State,
    http::{HeaderMap, StatusCode},
    routing::post,
};
use serde::Deserialize;
use serde_json::Value;
use sqlx::{Postgres, Transaction};
use uuid::Uuid;

use crate::core::{
    authorize,
    http::{ApiError, AppState, localized},
    user::Actor,
};

use super::{
    privileges::READ,
    recall::{MemorySearchItem, owned_reference},
};

pub(super) fn routes() -> Router<AppState> {
    Router::new().route("/api/memory/search", post(search))
}

#[derive(Deserialize)]
struct SearchRequest {
    agent_id: i32,
    #[serde(default)]
    query: String,
    limit: Option<u16>,
    #[serde(default)]
    node_kinds: Vec<String>,
    #[serde(default)]
    exclude_source_managed: bool,
    #[serde(flatten)]
    other: BTreeMap<String, Value>,
}

impl SearchRequest {
    fn identity(&self) -> Option<Uuid> {
        // The general contract can include indexed resources, even on an
        // exact local URI. Continue only when the request excludes that path.
        let local_only = self.node_kinds == ["memory"]
            || (self.exclude_source_managed && self.node_kinds.is_empty());
        if !local_only
            || self.other.iter().any(|(key, value)| !match key.as_str() {
                "target_at"
                | "keyword"
                | "filter_topic_item_id"
                | "filter_contact_item_id"
                | "semantic_query"
                | "memory_role"
                | "task_id"
                | "work_id"
                | "topic_item_id"
                | "contact_item_id" => value.is_null(),
                "exclude_temporal"
                | "strict_contact_scope"
                | "require_personal_subject"
                | "contextual_resources"
                | "exclude_agent_projections" => value.as_bool() == Some(false),
                _ => false,
            })
        {
            return None;
        }
        let value = self.query.trim();
        let raw_id = value.strip_prefix("memory://").unwrap_or(value);
        let id = Uuid::parse_str(raw_id).ok()?;
        (id.to_string() == raw_id).then_some(id)
    }
}

fn unported(headers: &HeaderMap) -> ApiError {
    ApiError::new(
        StatusCode::NOT_IMPLEMENTED,
        localized(
            headers,
            [
                "This request requires the canonical Memory search.",
                "Cette demande nécessite la recherche Mémoire canonique.",
                "此请求需要使用标准记忆搜索。",
            ],
        ),
    )
}

async fn search(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Json(request): Json<SearchRequest>,
) -> Result<Json<Vec<MemorySearchItem>>, ApiError> {
    let mut db = state.pool.begin().await?;
    require_read(&mut db, &actor, &headers).await?;
    if request.agent_id <= 0
        || request.query.chars().count() > 4_000
        || request
            .limit
            .is_some_and(|limit| !(1..=500).contains(&limit))
    {
        return Err(ApiError::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            localized(
                &headers,
                [
                    "Invalid Memory search.",
                    "Recherche Mémoire invalide.",
                    "记忆搜索无效。",
                ],
            ),
        ));
    }
    require_agent_scope(&mut db, &actor, request.agent_id, &headers).await?;
    let id = request.identity().ok_or_else(|| unported(&headers))?;
    let hit = owned_reference(&mut db, request.agent_id, id)
        .await?
        .ok_or_else(|| unported(&headers))?;
    db.commit().await?;
    Ok(Json(vec![hit.into()]))
}

pub(super) async fn require_read(
    db: &mut Transaction<'_, Postgres>,
    actor: &Actor,
    headers: &HeaderMap,
) -> Result<(), ApiError> {
    if !authorize::lock_any(db, actor.user.id, actor.role_id, READ).await? {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            localized(
                headers,
                [
                    "Memory access denied.",
                    "Accès à la mémoire refusé.",
                    "无权访问记忆。",
                ],
            ),
        ));
    }
    Ok(())
}

pub(super) async fn require_agent_scope(
    db: &mut Transaction<'_, Postgres>,
    actor: &Actor,
    agent_id: i32,
    headers: &HeaderMap,
) -> Result<(), ApiError> {
    let manage_all =
        authorize::lock_any(db, actor.user.id, actor.role_id, &["AGENT_MANAGE_ALL"]).await?;
    let agent_visible = sqlx::query_scalar::<_, i32>(
        "SELECT id FROM public.agents
         WHERE id = $1 AND deleted_at IS NULL AND (user_id = $2 OR $3)
         FOR SHARE",
    )
    .bind(agent_id)
    .bind(actor.user.id)
    .bind(manage_all)
    .fetch_optional(&mut **db)
    .await?;
    if agent_visible.is_none() {
        return Err(ApiError::new(
            StatusCode::NOT_FOUND,
            localized(
                headers,
                ["Agent not found.", "Agent introuvable.", "未找到智能体。"],
            ),
        ));
    }
    Ok(())
}

#[cfg(test)]
pub(super) mod tests;
