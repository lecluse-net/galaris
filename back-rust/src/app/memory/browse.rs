//! Native library reads with point and ranged calendar matches.

mod calendar_match;
mod request;

use std::collections::BTreeMap;

use axum::{
    Json, Router,
    extract::{State, rejection::JsonRejection},
    http::{HeaderMap, StatusCode},
    routing::post,
};
use chrono::{DateTime, Utc};
use futures_util::TryStreamExt;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::{PgConnection, types::Json as DbJson};
use uuid::Uuid;

use crate::{
    app::{
        document, dream,
        file_share::{self, CatalogueEntry, CatalogueProbeError, ConsoleMediaCheck, ConsoleMediaObservation},
    },
    core::{
        authorize,
        http::{ApiError, AppState, localized},
        params,
        user::Actor,
    },
};

use super::{projection::strip, router::{require_agent_scope, require_read}};
use request::{BrowseRequest, TemporalWindow};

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

fn statement(input: &BrowseRequest, scan: bool) -> String {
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
    let calendar_first = match (input.sort_by.is_none(), scan) {
        (true, true) => "(NOT f.calendar_candidate),",
        (true, false) => "(f.match_at IS NULL),",
        _ => "",
    };
    let ordering = format!("{calendar_first} {order} {direction} {nulls_last},
                           (f.item->>'created_at')::timestamptz DESC, f.id");
    let evidence = dream::evidence_source_sql();
    let memory = include_str!("browse/memory_candidates.sql")
        .replace("/* source admission */", &evidence);
    let statement = if scan { include_str!("browse/scan.sql") } else { include_str!("browse/read.sql") };
    statement
        .replace("/* browse selection */", include_str!("browse/selection.sql"))
        .replace("/* live Document graph references */", &document::agent_browse_graph_references_sql(&evidence))
        .replace("/* Document candidates */", &document::agent_browse_documents_sql())
        .replace("/* Memory candidates */", &memory)
        .replace("/* current file catalogue */", file_share::catalogue_entries_sql())
        .replace("/* media analysis admission */", &file_share::media_analysis_admission_sql())
        .replace("/* owner order join */", include_str!("browse/owner_order.sql"))
        .replace("/* page order */", &ordering)
}

#[derive(sqlx::FromRow)]
struct Page {
    total: i64,
    needs_provider: bool,
    hits: DbJson<Vec<PageHit>>,
    catalogue: DbJson<Vec<CatalogueEntry>>,
    console_media: DbJson<Vec<ConsoleMediaCheck>>,
}

#[derive(Deserialize)]
struct PageHit {
    id: Uuid,
    fingerprint: Option<String>,
    media_decision: i32,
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
            && (before["managed_source_kind"] != "media_analysis"
                || ["runtime", "sources"].iter().all(|key|
                    before["metadata"][*key] == after["metadata"][*key]))
    }
}

struct CheckedPage<'a> {
    ids: &'a [Uuid],
    catalogue: &'a [CatalogueEntry],
    media: &'a [ConsoleMediaObservation],
}

#[derive(sqlx::FromRow)]
struct CalendarCandidate {
    id: Uuid,
    anchor: Option<DbJson<Value>>,
    requires_source_check: bool,
}

#[derive(Serialize)]
struct CalendarSlot {
    id: Uuid,
    anchor: Option<Value>,
    match_at: Option<DateTime<Utc>>,
}

struct CalendarPage {
    total: i64,
    needs_provider: bool,
    slots: Vec<CalendarSlot>,
}

/// Stream just selection metadata in the same PostgreSQL snapshot as hydration.
/// Hold at most one page of witnesses. No transaction spans external I/O.
async fn scan_calendar(
    db: &mut PgConnection,
    input: &BrowseRequest,
    criteria: &Value,
    mail: bool,
    window: &TemporalWindow,
) -> Result<CalendarPage, sqlx::Error> {
    let sql = statement(input, true);
    let mut candidates = sqlx::query_as::<_, CalendarCandidate>(&sql)
        .bind(input.agent_id)
        .bind(criteria)
        .bind(input.offset)
        .bind(input.limit)
        .bind(mail)
        .bind(None::<&[Uuid]>)
        .bind(json!([]))
        .fetch(db);
    let mut page = CalendarPage { total: 0, needs_provider: false, slots: Vec::new() };
    while let Some(candidate) = candidates.try_next().await? {
        let anchor = candidate.anchor.map(|value| value.0).filter(|value| !value.is_null());
        let match_at = match anchor.as_ref() {
            Some(anchor) => {
                let Some(instant) = calendar_match::next_match(anchor, window.start, window.end, window.zone) else {
                    continue;
                };
                Some(instant)
            }
            None => None,
        };
        if page.total >= input.offset && page.slots.len() < input.limit as usize {
            page.slots.push(CalendarSlot { id: candidate.id, anchor, match_at });
        }
        page.total += 1;
        page.needs_provider |= candidate.requires_source_check;
    }
    Ok(page)
}

async fn select_page(
    db: &mut PgConnection,
    sql: &str,
    input: &BrowseRequest,
    criteria: &Value,
    mail: bool,
    checked: Option<CheckedPage<'_>>,
    calendar: Option<&[CalendarSlot]>,
) -> Result<Page, sqlx::Error> {
    sqlx::query_as::<_, Page>(sql)
        .bind(input.agent_id)
        .bind(criteria)
        .bind(if checked.is_some() || calendar.is_some() { 0 } else { input.offset })
        .bind(input.limit)
        .bind(mail)
        .bind(checked.as_ref().map(|proof| proof.ids))
        .bind(json!(checked.as_ref().map(|proof| proof.catalogue).unwrap_or_default()))
        .bind(json!(checked.map(|proof| proof.media).unwrap_or_default()))
        .bind(calendar.map(DbJson))
        .fetch_one(db)
        .await
}

fn provider_unavailable(headers: &HeaderMap) -> ApiError {
    ApiError::new(StatusCode::SERVICE_UNAVAILABLE, localized(headers, [
        "A Memory file provider is unavailable.",
        "Un fournisseur de fichiers de la Mémoire est indisponible.",
        "记忆文件提供方暂时不可用。",
    ]))
}

fn admitted_hits(hits: Vec<PageHit>, headers: &HeaderMap) -> Result<Vec<Value>, ApiError> {
    if hits.iter().any(|hit| hit.media_decision == 3) {
        return Err(provider_unavailable(headers));
    }
    if hits.iter().any(|hit| matches!(hit.media_decision, 2 | 4)) {
        return Err(unported(headers));
    }
    Ok(hits.into_iter().filter(|hit| hit.media_decision == 1).map(|hit| hit.hit).collect())
}

async fn browse(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    input: Result<Json<BrowseRequest>, JsonRejection>,
) -> Result<Json<Value>, ApiError> {
    let may_scan = input.as_ref().is_ok_and(|value| {
        value.temporal.as_ref().is_some_and(|filter| filter.lookahead_hours != Some(0))
    });
    let mut db = if may_scan {
        state.pool.begin_with("BEGIN ISOLATION LEVEL REPEATABLE READ").await?
    } else {
        state.pool.begin().await?
    };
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
    if !strip(&input.query).is_empty() || input.recall_query.as_deref().is_some_and(|q| !strip(q).is_empty()) {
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
    let sql = statement(&input, false);
    let mail = authorize::lock_any(&mut db, actor.user.id, actor.role_id, &["MAIL_ACCESS", "MAIL_EDIT"]).await?;
    let calendar = match window.as_ref().filter(|window| window.start != window.end) {
        Some(window) => Some(scan_calendar(&mut db, &input, &criteria, mail, window).await?),
        None => None,
    };
    if calendar.as_ref().is_some_and(|page| page.needs_provider) {
        return Err(unported(&headers));
    }
    let calendar_slots = calendar.as_ref().map(|page| page.slots.as_slice());
    let page = select_page(&mut db, &sql, &input, &criteria, mail, None, calendar_slots).await?;
    if page.needs_provider {
        return Err(unported(&headers));
    }
    db.commit().await?;
    let total = calendar.as_ref().map_or(page.total, |scan| scan.total);
    let candidates = if page.catalogue.is_empty() && page.console_media.is_empty() {
        page.hits.0
    } else {
        let confirmed = if page.catalogue.is_empty() { Vec::new() } else {
            file_share::probe_catalogue(&state.pool, state.encryption.as_deref(),
                input.agent_id, mail, &page.catalogue).await.map_err(|error| match error {
                CatalogueProbeError::Database(error) => error.into(),
                CatalogueProbeError::Unsupported => unported(&headers),
                CatalogueProbeError::Unavailable => provider_unavailable(&headers),
            })?
        };
        let media = if page.console_media.is_empty() { Vec::new() } else {
            file_share::probe_console_media(&state.pool, state.encryption.as_deref(),
                input.agent_id, &page.console_media).await?
        };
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
            Some(CheckedPage { ids: &ids, catalogue: &confirmed, media: &media }), calendar_slots).await?;
        current.commit().await?;
        let mut fresh: BTreeMap<_, _> = fresh.hits.0.into_iter().map(|candidate| (candidate.id, candidate)).collect();
        page.hits.0.into_iter().filter_map(|initial| {
            fresh.remove(&initial.id).filter(|candidate| initial.same_source_as(candidate))
        }).collect()
    };
    let hits = admitted_hits(candidates, &headers)?;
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
