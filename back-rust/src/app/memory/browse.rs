//! Native first-page and point-calendar reads of the Memory library.

mod request;

use axum::{
    Json, Router,
    extract::{State, rejection::JsonRejection},
    http::{HeaderMap, StatusCode},
    routing::post,
};
use chrono::Utc;
use serde_json::{Value, json};

use crate::{
    app::document,
    core::{
        http::{ApiError, AppState, localized},
        params,
        user::Actor,
    },
};

use super::{projection::strip, router::{require_agent_scope, require_read}};
use request::BrowseRequest;

pub(super) fn routes() -> Router<AppState> {
    Router::new().route("/api/memory/browse", post(browse))
}

fn invalid(headers: &HeaderMap) -> ApiError {
    ApiError::new(StatusCode::UNPROCESSABLE_ENTITY, localized(headers, [
        "Invalid Memory browse request.",
        "Demande de navigation Mémoire invalide.",
        "记忆浏览请求无效。",
    ]))
}

fn unported(headers: &HeaderMap) -> ApiError {
    ApiError::new(StatusCode::NOT_IMPLEMENTED, localized(headers, [
        "This Memory browse still requires a provider or search capability outside native Rust.",
        "Cette lecture Mémoire nécessite encore une source ou une recherche non portée en Rust.",
        "此记忆浏览仍需要另一个数据源或搜索功能。",
    ]))
}

fn statement(input: &BrowseRequest) -> String {
    let order = match input.sort_by.as_ref().map(|sort| sort.as_str()) {
        Some("title") => "lower(f.item->>'title')",
        Some("owner") => "owner.name",
        Some("visibility") => "f.item->>'visibility'",
        Some("access_count") => "(f.item->>'access_count')::bigint",
        Some("last_accessed_at") => "(f.item->>'last_accessed_at')::timestamptz",
        Some("updated_at") => "coalesce((f.item->>'updated_at')::timestamptz,(f.item->>'created_at')::timestamptz)",
        _ => "(f.item->>'last_accessed_at')::timestamptz",
    };
    let direction = if input.sort_by.is_none() || input.sort_desc { "DESC" } else { "ASC" };
    let nulls_last = if input.sort_by.as_ref().is_none_or(|sort| sort.as_str() == "last_accessed_at") {
        "NULLS LAST"
    } else {
        ""
    };
    let calendar_first = if input.sort_by.is_none() { "(f.match_at IS NULL)," } else { "" };
    let ordering = format!("{calendar_first} {order} {direction} {nulls_last},
                           (f.item->>'created_at')::timestamptz DESC, f.id");
    include_str!("browse/read.sql")
        .replace("/* live Document graph references */", &document::agent_browse_graph_references_sql())
        .replace("/* Document candidates */", &document::agent_browse_documents_sql())
        .replace("/* Memory candidates */", include_str!("browse/memory_candidates.sql"))
        .replace("/* page order */", &ordering)
}

#[derive(sqlx::FromRow)]
struct Page {
    total: i64,
    needs_provider: bool,
    hits: Value,
}

async fn browse(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    input: Result<Json<BrowseRequest>, JsonRejection>,
) -> Result<Json<Value>, ApiError> {
    let mut db = state.pool.begin().await?;
    require_read(&mut db, &actor, &headers).await?;
    let Json(input) = input.map_err(|_| invalid(&headers))?;
    if !input.validate() {
        return Err(invalid(&headers));
    }
    require_agent_scope(&mut db, &actor, input.agent_id, &headers).await?;
    let defaults = params::stored_value_in(&mut *db, "MEMORY_TEMPORAL_LOOKAHEAD_HOURS").await?;
    let hours = params::normalized_runtime_value("MEMORY_TEMPORAL_LOOKAHEAD_HOURS", defaults.as_deref())
        .and_then(|value| value.parse::<i64>().ok())
        .ok_or_else(ApiError::internal)?;
    let now = Utc::now();
    let window = input.temporal_window(now, hours).map_err(|_| invalid(&headers))?;
    if !strip(&input.query).is_empty() || input.recall_query.as_deref().is_some_and(|q| !strip(q).is_empty())
        || window.as_ref().is_some_and(|window| window.start != window.end)
    {
        return Err(unported(&headers));
    }
    let criteria = json!({
        "now": now,
        "target": window.as_ref().map(|window| window.start),
        "timezone": window.as_ref().map(|window| window.timezone.as_str()),
        "kinds": input.node_kinds.iter().map(|kind| kind.as_str()).collect::<Vec<_>>(),
        "keyword": input.keyword.as_deref().map(strip).filter(|v| !v.is_empty()),
        "role": input.memory_role.as_ref().map(|role| role.as_str()),
        "topic_filter": input.filter_topic_item_id,
        "contact_filter": input.filter_contact_item_id,
        "topic_context": input.topic_item_id,
        "contact_context": input.contact_item_id,
        "strict_contact": input.strict_contact_scope,
        "personal_subject": input.require_personal_subject,
        "exclude_temporal": input.exclude_temporal,
        "exclude_topic": input.exclude_topic_projections,
        "exclude_agent": input.exclude_agent_projections,
        "exclude_managed": input.exclude_source_managed,
    });
    sqlx::query("SET LOCAL jit = off").execute(&mut *db).await?;
    let page = sqlx::query_as::<_, Page>(&statement(&input))
        .bind(input.agent_id)
        .bind(criteria)
        .bind(input.offset)
        .bind(input.limit)
        .fetch_one(&mut *db)
        .await?;
    if page.needs_provider {
        return Err(unported(&headers));
    }
    db.commit().await?;
    Ok(Json(json!({
        "query": "",
        "temporal_window": window,
        "hits": page.hits,
        "total": page.total,
        "has_more": input.offset.saturating_add(input.limit) < page.total,
        "recall_truncated": false,
        "degradation_reason": null,
    })))
}
