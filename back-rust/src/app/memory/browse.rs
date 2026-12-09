//! Native first-page and point-calendar reads of the Memory library.

mod request;

use std::collections::BTreeMap;

use axum::{
    Json, Router,
    extract::{State, rejection::JsonRejection},
    http::{HeaderMap, StatusCode},
    routing::post,
};
use chrono::Utc;
use serde::Deserialize;
use serde_json::{Value, json};
use sqlx::{PgConnection, types::Json as DbJson};
use uuid::Uuid;

use crate::{
    app::{document, dream, file_share::{self, CatalogueEntry, CatalogueProbeError}},
    core::{
        authorize,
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
    let evidence = dream::evidence_source_sql();
    let memory = include_str!("browse/memory_candidates.sql")
        .replace("/* source admission */", &evidence);
    include_str!("browse/read.sql")
        .replace("/* live Document graph references */", &document::agent_browse_graph_references_sql(&evidence))
        .replace("/* Document candidates */", &document::agent_browse_documents_sql())
        .replace("/* Memory candidates */", &memory)
        .replace("/* current file catalogue */", file_share::catalogue_entries_sql())
        .replace("/* page order */", &ordering)
}

#[derive(sqlx::FromRow)]
struct Page {
    total: i64,
    needs_provider: bool,
    hits: DbJson<Vec<PageHit>>,
    catalogue: DbJson<Vec<CatalogueEntry>>,
}

#[derive(Deserialize)]
struct PageHit {
    id: Uuid,
    fingerprint: Option<String>,
    hit: Value,
}

impl PageHit {
    fn same_source_as(&self, fresh: &Self) -> bool {
        let before = &self.hit["item"];
        let after = &fresh.hit["item"];
        self.fingerprint == fresh.fingerprint
            && ["node_kind", "revision", "lock_version", "content_hash", "document_revision",
                "owner_agent_id", "owner_user_id", "managed_source_kind", "managed_source_ref"]
                .iter()
                .all(|key| before[*key] == after[*key])
            && before["metadata"]["document_summary_hash"] == after["metadata"]["document_summary_hash"]
    }
}

async fn select_page(
    db: &mut PgConnection,
    sql: &str,
    input: &BrowseRequest,
    criteria: &Value,
    mail: bool,
    checked: Option<(&[Uuid], &[CatalogueEntry])>,
) -> Result<Page, sqlx::Error> {
    sqlx::query_as::<_, Page>(sql)
        .bind(input.agent_id)
        .bind(criteria)
        .bind(if checked.is_some() { 0 } else { input.offset })
        .bind(input.limit)
        .bind(mail)
        .bind(checked.map(|(ids, _)| ids))
        .bind(json!(checked.map(|(_, entries)| entries).unwrap_or_default()))
        .fetch_one(db)
        .await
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
    let mut criteria = json!({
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
    let sql = statement(&input);
    let mail = authorize::lock_any(&mut db, actor.user.id, actor.role_id, &["MAIL_ACCESS", "MAIL_EDIT"]).await?;
    let page = select_page(&mut db, &sql, &input, &criteria, mail, None).await?;
    if page.needs_provider {
        return Err(unported(&headers));
    }
    db.commit().await?;
    let total = page.total;
    let hits: Vec<_> = if page.catalogue.is_empty() {
        page.hits.0.into_iter().map(|candidate| candidate.hit).collect()
    } else {
        let confirmed = file_share::probe_catalogue(&state.pool, state.encryption.as_deref(),
            input.agent_id, mail, &page.catalogue).await.map_err(|error| match error {
                CatalogueProbeError::Database(error) => error.into(),
                CatalogueProbeError::Unsupported => unported(&headers),
                CatalogueProbeError::Unavailable => ApiError::new(StatusCode::SERVICE_UNAVAILABLE, localized(&headers, [
                    "A Memory file provider is unavailable.",
                    "Un fournisseur de fichiers de la Mémoire est indisponible.",
                    "记忆文件提供方暂时不可用。",
                ])),
            })?;
        // Never hold the earlier locks or a PostgreSQL snapshot over network I/O.
        // Admit the original slots in a new statement against fresh rights and bindings.
        let mut current = state.pool.begin().await?;
        require_read(&mut current, &actor, &headers).await?;
        require_agent_scope(&mut current, &actor, input.agent_id, &headers).await?;
        let mail = authorize::lock_any(&mut current, actor.user.id, actor.role_id, &["MAIL_ACCESS", "MAIL_EDIT"]).await?;
        criteria["now"] = json!(Utc::now());
        let ids: Vec<_> = page.hits.iter().map(|candidate| candidate.id).collect();
        sqlx::query("SET LOCAL jit = off").execute(&mut *current).await?;
        let fresh = select_page(&mut current, &sql, &input, &criteria, mail,
            Some((&ids, &confirmed))).await?;
        current.commit().await?;
        let fresh: BTreeMap<_, _> = fresh.hits.0.into_iter().map(|candidate| (candidate.id, candidate)).collect();
        page.hits.0.into_iter().filter_map(|initial| {
            fresh.get(&initial.id).filter(|candidate| initial.same_source_as(candidate))
                .map(|candidate| candidate.hit.clone())
        }).collect()
    };
    Ok(Json(json!({
        "query": "",
        "temporal_window": window,
        "hits": hits,
        "total": total,
        "has_more": input.offset.saturating_add(input.limit) < total,
        "recall_truncated": false,
        "degradation_reason": null,
    })))
}
