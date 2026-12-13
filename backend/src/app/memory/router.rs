//! Canonical score-free search, including scoped recall and indexed resources.
mod indexed;

use std::collections::BTreeMap;

use axum::{
    Extension, Json, Router,
    extract::{State, rejection::JsonRejection},
    http::{HeaderMap, StatusCode},
    routing::post,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::{Postgres, Transaction};
use uuid::Uuid;

use crate::core::{
    authorize,
    http::{ApiError, AppState, localized},
    params,
    user::Actor,
};

use super::{
    browse, federated,
    privileges::READ,
    recall::{MemorySearchItem, owned_reference},
};

pub(super) fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/memory/search", post(search))
        .route("/api/memory/recall", post(search))
}

#[derive(Deserialize, Serialize)]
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

fn invalid(headers: &HeaderMap) -> ApiError {
    ApiError::new(
        StatusCode::UNPROCESSABLE_ENTITY,
        localized(
            headers,
            [
                "Invalid Memory search.",
                "Recherche Mémoire invalide.",
                "记忆搜索无效。",
            ],
        ),
    )
}

async fn search(
    State(state): State<AppState>,
    actor: Actor,
    snapshots: Option<Extension<crate::app::documentation::Snapshots>>,
    headers: HeaderMap,
    input: Result<Json<SearchRequest>, JsonRejection>,
) -> Result<Json<Value>, ApiError> {
    let mut db = state.pool.begin().await?;
    require_read(&mut db, &actor, &headers).await?;
    let Json(mut request) = input.map_err(|_| invalid(&headers))?;
    if request.other.iter().any(|(key, value)| match key.as_str() {
        "target_at"
        | "keyword"
        | "filter_topic_item_id"
        | "filter_contact_item_id"
        | "memory_role"
        | "work_id"
        | "topic_item_id"
        | "contact_item_id"
        | "exclude_temporal"
        | "strict_contact_scope" => false,
        "semantic_query" => {
            !value.is_null() && value.as_str().is_none_or(|s| s.chars().count() > 4000)
        }
        "require_personal_subject" | "contextual_resources" | "exclude_agent_projections" => {
            !value.is_boolean()
        }
        _ => true,
    }) {
        return Err(invalid(&headers));
    }
    // The HTTP facade does not forward these internal recall flags.
    for field in [
        "require_personal_subject",
        "contextual_resources",
        "exclude_agent_projections",
    ] {
        request.other.remove(field);
    }
    let names = ["MEMORY_CONTEXT_MAX_ITEMS", "MEMORY_RECALL_CANDIDATE_LIMIT"];
    let stored = params::stored_values_in(&mut *db, &names).await?;
    let setting = |name| {
        params::normalized_runtime_value(name, stored.get(name).and_then(Option::as_deref))
            .and_then(|v| v.parse::<u16>().ok())
            .map(|n| n.clamp(1, 500))
            .ok_or_else(ApiError::internal)
    };
    let limit = request.limit.unwrap_or(setting(names[0])?);
    request.limit = Some(limit);
    let candidates = setting(names[1])?.max(limit);
    let wire = json!(request);
    let search = browse::recall_input(wire.clone()).ok_or_else(|| invalid(&headers))?;
    let started = std::time::Instant::now();
    require_agent_scope(&mut db, &actor, request.agent_id, &headers).await?;
    if let Some(id) = request.identity()
        && let Some(hit) = owned_reference(&mut db, request.agent_id, id).await?
    {
        db.commit().await?;
        super::metrics::observe(started, 1, false, None, browse::RecallKind::Internal);
        return Ok(Json(json!([MemorySearchItem::from(hit)])));
    }
    db.commit().await?;
    let federate = !request.query.trim().is_empty() && !request.exclude_source_managed;
    let indexed = if federate {
        indexed::search(&state, &actor, &headers, &wire).await?
    } else {
        Vec::new()
    };
    let options = browse::RecallOptions {
        semantic: wire["semantic_query"].as_str().filter(|s| !s.is_empty()),
        candidates,
        kind: browse::RecallKind::Internal,
    };
    let hits = browse::recall(&state, snapshots, &actor, &headers, search, options).await?;
    let memory = hits.iter().map(super::recall::public_item).collect();
    let result = if federate {
        federated::rank(&wire, memory, indexed)
    } else {
        memory
    };
    Ok(Json(Value::Array(result)))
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
