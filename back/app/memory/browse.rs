//! Native library reads with point and ranged calendar matches.

pub(super) mod agenda;
pub(super) mod calendar_match;
pub(super) mod chronology;
pub(super) mod excerpt;
#[path = "file_search.rs"]
pub(super) mod file_search;
pub(crate) mod federated;
mod hybrid;
pub(super) mod lexical;
mod ranking;
mod request;
pub(super) mod semantic;
pub(crate) mod upcoming;

use std::{collections::BTreeMap, sync::LazyLock};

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
use sqlx::{Acquire, PgConnection, types::Json as DbJson};
use uuid::Uuid;

use crate::{
    app::{
        document,
        file_share::{self, CatalogueEntry, CatalogueProbeError, MediaCheck, MediaObservation},
    },
    core::{
        authorize,
        http::{ApiError, AppState, localized},
        params,
        user::Actor,
    },
};

use super::{
    access::{Access, MAIL, require_read},
    projection::strip,
};
use request::{BrowseRequest, TemporalWindow};
pub(super) use request::timezone_name;

pub(super) fn routes() -> Router<AppState> {
    Router::new().route("/api/memory/browse", post(browse))
}

fn invalid(headers: &HeaderMap) -> ApiError {
    ApiError::new(
        StatusCode::UNPROCESSABLE_ENTITY,
        localized(
            headers,
            [
                "Invalid Memory browse request.",
                "Demande de navigation Mémoire invalide.",
                "记忆浏览请求无效。",
            ],
        ),
    )
}

fn statement(input: &BrowseRequest, scan: bool) -> String {
    let template = if scan {
        include_str!("browse/scan.sql")
    } else {
        include_str!("browse/read.sql")
    };
    page_statement(input, scan, template)
}

fn page_statement(input: &BrowseRequest, scan: bool, template: &str) -> String {
    let sort = input.sort_by.map(|field| field.as_str());
    let ranked = sort.is_none() && !strip(&input.query).is_empty();
    let sort_key = match sort {
        Some("title") => "lower(s.title)",
        Some("owner") => "owner.name",
        Some("visibility") => "s.visibility",
        Some("access_count") => "s.access_count",
        Some("updated_at") => "coalesce(s.updated_at, s.created_at)",
        None if ranked => "coalesce(s.updated_at, s.created_at)",
        _ => "s.last_accessed_at",
    };
    let owner = if sort == Some("owner") {
        include_str!("browse/owner_order.sql")
    } else {
        ""
    };
    let direction = if sort.is_none() || input.sort_desc {
        "DESC"
    } else {
        "ASC"
    };
    let nulls_last = if matches!(sort, None | Some("last_accessed_at")) {
        "NULLS LAST"
    } else {
        ""
    };
    let calendar_first = match (sort.is_none(), scan) {
        (true, true) => "(NOT p.calendar_candidate),",
        (true, false) => "(p.match_at IS NULL),",
        _ => "",
    };
    let score = if ranked { "p.score DESC," } else { "" };
    // Use the same total order to select the page and aggregate its hydrated rows.
    let ordering = format!(
        "{calendar_first} {score} p.sort_key {direction} {nulls_last}, p.created_at DESC, p.id"
    );
    selection_statement(template)
        .replace("/* sort key */", sort_key)
        .replace("/* owner order join */", owner)
        .replace("/* page order */", &ordering)
}

fn selection_statement(template: &str) -> String {
    selection_with_catalogue(template, file_share::catalogue_entries_sql())
}

pub(crate) static EVIDENCE_SOURCE: std::sync::OnceLock<fn() -> &'static str> =
    std::sync::OnceLock::new();

pub(super) fn evidence_source_sql() -> &'static str {
    #[cfg(test)]
    crate::bind_dream_consumers();
    let source = EVIDENCE_SOURCE.get().expect("Evidence source bound at startup");
    source()
}

/// Expand only the immutable SQL. Actor, rights, accounts, catalogue
/// bindings and candidate evidence are still evaluated on every read.
fn selection(scope: &str) -> String {
    let evidence = evidence_source_sql();
    let memory =
        concat!(include_str!("browse/memory_candidates.sql"), "\n", include_str!("process_visibility.sql"))
            .replace("/* requires evidence */", include_str!("browse/requires_evidence.sql"))
            .replace("/* source admission */", evidence);
    // Apply Memory's exact Unicode folding and field weights to live Document
    // fields. Its graph companion can lag behind the current revision.
    let folded_vector = include_str!("search_vector_folded.sql")
        .trim()
        .strip_prefix("GENERATED ALWAYS AS (")
        .and_then(|sql| sql.strip_suffix(") STORED"))
        .expect("generated Memory search vector expression");
    let (before, after) = include_str!("browse/selection.sql")
        .split_once("/* Memory candidates */")
        .expect("Memory selection must contain its candidate scope");
    format!("{before}{memory}\n{scope}{after}")
        .replace(
            "/* live Document graph references */",
            &document::agent_browse_graph_references_sql(evidence),
        )
        .replace(
            "/* Document candidates */",
            &document::agent_browse_documents_sql(folded_vector),
        )
}

pub(super) fn selection_with_catalogue(template: &str, catalogue: &str) -> String {
    static BROWSE: LazyLock<String> = LazyLock::new(|| selection(""));
    static ITEM: LazyLock<String> = LazyLock::new(|| {
        include_str!("browse/item.sql").replace("/* Document item */", document::AGENT_BROWSE_ITEM_SQL)
    });
    static MEDIA: LazyLock<String> = LazyLock::new(|| {
        file_share::media_analysis_admission_sql(
            include_str!("browse/media_source.sql"),
            include_str!("browse/media_dependencies.sql"),
        )
    });
    let expanded;
    let template = if template.contains("/* browse selection */") {
        expanded = template.replace("/* browse selection */", BROWSE.as_str());
        &expanded
    } else {
        // Private file queries already embed their stricter candidate scope.
        template
    };
    let statement = template
        .replace("/* browse item */", ITEM.as_str())
        .replace("/* current file catalogue */", catalogue)
        .replace("/* media analysis admission */", MEDIA.as_str());
    crate::app::messenger::with_archive_accounts(&statement, "$2::jsonb->'archive_accounts'")
}

#[derive(sqlx::FromRow)]
struct Page {
    total: i64,
    hits: DbJson<Vec<PageHit>>,
    catalogue: DbJson<Vec<CatalogueEntry>>,
    remote_media: DbJson<Vec<MediaCheck>>,
}

#[derive(Deserialize)]
struct PageHit {
    id: Uuid,
    long_text: bool,
    fingerprint: Option<String>,
    media_decision: i32,
    contact_checks: Vec<Uuid>,
    local_checks: Value,
    hit: Value,
}

impl PageHit {
    fn same_source_as(&self, fresh: &Self) -> bool {
        let before = &self.hit["item"];
        let after = &fresh.hit["item"];
        self.fingerprint == fresh.fingerprint
            && [
                "node_kind",
                "revision",
                "lock_version",
                "content_hash",
                "document_revision",
                "owner_agent_id",
                "owner_user_id",
                "managed_source_kind",
                "managed_source_ref",
            ]
            .iter()
            .all(|key| before[*key] == after[*key])
            && before["metadata"]["document_summary_hash"]
                == after["metadata"]["document_summary_hash"]
            && (before["managed_source_kind"] != "media_analysis"
                || ["runtime", "sources"]
                    .iter()
                    .all(|key| before["metadata"][*key] == after["metadata"][*key]))
    }
}

struct CheckedPage<'a> {
    ids: &'a [Uuid],
    catalogue: &'a [CatalogueEntry],
    media: &'a [MediaObservation],
}

#[derive(sqlx::FromRow)]
struct CalendarCandidate {
    id: Uuid,
    anchor: Option<DbJson<Value>>,
}

#[derive(Serialize)]
struct CalendarSlot {
    id: Uuid,
    anchor: Option<Value>,
    match_at: Option<DateTime<Utc>>,
}

struct CalendarPage {
    total: i64,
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
    let mut candidates = sqlx::query_as::<_, CalendarCandidate>(sqlx::AssertSqlSafe(sql.as_str()))
        .bind(input.agent_id)
        .bind(criteria)
        .bind(input.offset)
        .bind(input.limit)
        .bind(mail)
        .bind(None::<&[Uuid]>)
        .bind(json!([]))
        .fetch(db);
    let mut page = CalendarPage {
        total: 0,
        slots: Vec::new(),
    };
    while let Some(candidate) = candidates.try_next().await? {
        let anchor = candidate
            .anchor
            .map(|value| value.0)
            .filter(|value| !value.is_null());
        let match_at = match anchor.as_ref() {
            Some(anchor) => {
                let Some(instant) =
                    calendar_match::next_match(anchor, window.start, window.end, window.zone)
                else {
                    continue;
                };
                Some(instant)
            }
            None => None,
        };
        if page.total >= input.offset && page.slots.len() < input.limit as usize {
            page.slots.push(CalendarSlot {
                id: candidate.id,
                anchor,
                match_at,
            });
        }
        page.total += 1;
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
    sqlx::query_as::<_, Page>(sqlx::AssertSqlSafe(sql))
        .bind(input.agent_id)
        .bind(criteria)
        .bind(if checked.is_some() || calendar.is_some() {
            0
        } else {
            input.offset
        })
        .bind(input.limit)
        .bind(mail)
        .bind(checked.as_ref().map(|proof| proof.ids))
        .bind(json!(
            checked
                .as_ref()
                .map(|proof| proof.catalogue)
                .unwrap_or_default()
        ))
        .bind(json!(
            checked
                .as_ref()
                .map(|proof| proof.media)
                .unwrap_or_default()
        ))
        .bind(calendar.map(DbJson))
        .fetch_one(db)
        .await
}

fn provider_unavailable(headers: &HeaderMap) -> ApiError {
    ApiError::new(
        StatusCode::SERVICE_UNAVAILABLE,
        localized(
            headers,
            [
                "A Memory file provider is unavailable.",
                "Un fournisseur de fichiers de la Mémoire est indisponible.",
                "记忆文件提供方暂时不可用。",
            ],
        ),
    )
}

fn check_media(hits: &[PageHit], headers: &HeaderMap) -> Result<(), ApiError> {
    // Unknown or unprovable dependencies (2) exclude this hit alone. Real
    // provider failures (3) and unfinished rechecks still fail the request.
    if hits.iter().any(|hit| !matches!(hit.media_decision, 0..=2)) {
        return Err(provider_unavailable(headers));
    }
    Ok(())
}

fn admitted_hits(hits: Vec<PageHit>, headers: &HeaderMap) -> Result<Vec<Value>, ApiError> {
    check_media(&hits, headers)?;
    Ok(hits
        .into_iter()
        .filter(|hit| hit.media_decision == 1)
        .map(|hit| hit.hit)
        .collect())
}

type Snapshot = sqlx::Transaction<'static, sqlx::Postgres>;

/// Chosen by the caller in Rust, never by a browse or search request body.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum RecallKind {
    Internal,
    Lab,
}

impl RecallKind {
    async fn authorize(
        self,
        db: &mut Snapshot,
        actor: &Actor,
        headers: &HeaderMap,
        recheck_identity: bool,
    ) -> Result<Access, ApiError> {
        if recheck_identity || self == Self::Lab {
            actor.lock_identity(db, headers).await?;
        }
        match self {
            Self::Internal => require_read(db, actor, headers, MAIL).await,
            Self::Lab => Access::lock(db, actor, &["MEMORY_EXTRACTION_EVALUATION_EDIT"], MAIL)
                .await?
                .ok_or_else(|| ApiError::new(
                    StatusCode::FORBIDDEN,
                    "The required privilege is no longer available",
                )),
        }
    }
}

struct Reader<'a> {
    kind: RecallKind,
    verified: Vec<crate::app::messenger::VerifiedArchive>,
    documentation: Option<&'a crate::app::documentation::Snapshots>,
    state: &'a AppState,
    actor: &'a Actor,
    headers: &'a HeaderMap,
}

async fn catalogue_access(db: &mut Snapshot, agent: i32) -> Result<bool, ApiError> {
    use crate::app::{inference::contracts::InferenceError, services::native_capabilities};
    match native_capabilities::documentation_source_access(db, agent).await {
        Ok(()) => Ok(true),
        Err(InferenceError::Forbidden) => Ok(false),
        Err(_) => Err(ApiError::internal()),
    }
}

impl Reader<'_> {
    async fn verify_archives(
        &mut self,
        mut db: Snapshot,
        input: &BrowseRequest,
        exact: Option<Uuid>,
        mut mail: bool,
        criteria: &mut Value,
    ) -> Result<(Snapshot, bool), ApiError> {
        for (connection_id, service_id, protocol) in
            self.archive_targets(&mut db, input, exact, mail).await?
        {
            db.commit().await?;
            self.verified.extend(
                crate::app::messenger::verify_archive(
                    self.state,
                    input.agent_id,
                    connection_id,
                    service_id,
                    &protocol,
                )
                .await,
            );
            (db, mail) = self.reopen(input.agent_id, criteria).await?;
            criteria["now"] = json!(Utc::now());
        }
        Ok((db, mail))
    }

    async fn archive_targets(
        &self,
        db: &mut PgConnection,
        input: &BrowseRequest,
        exact: Option<Uuid>,
        mail: bool,
    ) -> Result<Vec<(i32, i32, String)>, sqlx::Error> {
        let accounts = crate::app::messenger::remote_archives(db, input.agent_id).await?;
        if accounts.is_empty() || self.state.encryption.is_none() {
            return Ok(Vec::new());
        }
        let sql = include_str!("browse/remote_archives.sql")
            .replace(
                "/* document rights */",
                &crate::app::document::agent_graph_references_sql(),
            )
            .replace(
                "/* catalogue bindings */",
                file_share::catalogue_entries_sql(),
            );
        sqlx::query_as(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(input.agent_id)
            .bind(exact)
            .bind(input.exclude_source_managed)
            .bind(accounts)
            .bind(mail)
            .bind(None::<&[Uuid]>)
            .fetch_all(db)
            .await
    }

    async fn reopen(&self, agent: i32, criteria: &mut Value) -> Result<(Snapshot, bool), ApiError> {
        let mut db = self
            .state
            .pool
            .begin_with("BEGIN ISOLATION LEVEL REPEATABLE READ")
            .await?;
        // The transaction was released for provider I/O. Recheck both the
        // signed-in identity and its current grants before returning a page.
        let access = self.kind.authorize(&mut db, self.actor, self.headers, true).await?;
        access.require_agent(&mut db, agent, self.headers).await?;
        sqlx::query("SET LOCAL jit = off").execute(&mut *db).await?;
        criteria["archive_accounts"] = json!(
            crate::app::messenger::archived_accounts(
                &mut db,
                agent,
                self.state.encryption.as_deref(),
                &self.verified,
            )
            .await?
        );
        Ok((db, access.mail))
    }

    /// Both recall candidates and final page slots require the same live probes.
    /// Drop the read snapshot before provider I/O and reopen under current rights.
    async fn page(
        &self,
        mut db: Snapshot,
        mail: bool,
        input: &BrowseRequest,
        criteria: &mut Value,
        calendar_slots: Option<&[CalendarSlot]>,
    ) -> Result<(Snapshot, bool, Page), ApiError> {
        let sql = statement(input, false);
        let mut page =
            select_page(&mut db, &sql, input, criteria, mail, None, calendar_slots).await?;
        let query = input
            .recall_query
            .as_deref()
            .filter(|value| !input.hybrid && !value.is_empty())
            .unwrap_or_else(|| strip(&input.query));
        let needs_docs = page.hits.iter().any(|hit| {
            hit.media_decision == 5
                || (hit.media_decision == 4
                    && hit.local_checks.as_object().is_some_and(|sources| {
                        sources
                            .keys()
                            .any(|uri| uri.starts_with("galaris://documentation/"))
                    }))
        });
        let needs_contacts = page.hits.iter().any(|hit| hit.media_decision == 6);
        if page.catalogue.is_empty()
            && page.remote_media.is_empty()
            && !needs_docs
            && !needs_contacts
        {
            if !query.is_empty() {
                excerpt::hydrate(&mut db, &mut page.hits, query).await?;
            }
            return Ok((db, mail, page));
        }
        let load_docs = needs_docs && catalogue_access(&mut db, input.agent_id).await?;
        db.commit().await?;
        let confirmed = if page.catalogue.is_empty() {
            Vec::new()
        } else {
            file_share::probe_catalogue(
                &self.state.pool,
                self.state.encryption.as_deref(),
                input.agent_id,
                mail,
                &page.catalogue,
                &self.verified,
            )
            .await
            .map_err(|error| match error {
                CatalogueProbeError::Database(error) => error.into(),
                CatalogueProbeError::Unavailable => provider_unavailable(self.headers),
            })?
        };
        let media = if page.remote_media.is_empty() {
            Vec::new()
        } else {
            file_share::probe_remote_media(
                &self.state.pool,
                self.state.encryption.as_deref(),
                input.agent_id,
                mail,
                &page.remote_media,
            )
            .await?
        };
        let corpus = match self.documentation {
            Some(snapshots) if load_docs => snapshots.current().await.ok(),
            _ => None,
        };
        let (mut current, mail) = self.reopen(input.agent_id, criteria).await?;
        let corpus = if corpus.is_some() && catalogue_access(&mut current, input.agent_id).await? {
            corpus
        } else {
            None
        };
        criteria["now"] = json!(Utc::now());
        let ids: Vec<_> = page.hits.iter().map(|candidate| candidate.id).collect();
        let fresh = select_page(
            &mut current,
            &sql,
            input,
            criteria,
            mail,
            Some(CheckedPage {
                ids: &ids,
                catalogue: &confirmed,
                media: &media,
            }),
            calendar_slots,
        )
        .await?;
        let mut fresh: BTreeMap<_, _> = fresh
            .hits
            .0
            .into_iter()
            .map(|candidate| (candidate.id, candidate))
            .collect();
        page.hits.0 = page
            .hits
            .0
            .into_iter()
            .filter_map(|initial| {
                fresh
                    .remove(&initial.id)
                    .filter(|candidate| initial.same_source_as(candidate))
            })
            .collect();
        let mut contacts: Vec<_> = page
            .hits
            .iter()
            .filter(|hit| matches!(hit.media_decision, 5 | 6))
            .flat_map(|hit| hit.contact_checks.iter().copied())
            .collect();
        contacts.sort_unstable();
        contacts.dedup();
        let checksums = crate::app::contact::resources::memory_checksums(
            &mut current,
            input.agent_id,
            &contacts,
        )
        .await?;
        for hit in page
            .hits
            .iter_mut()
            .filter(|hit| matches!(hit.media_decision, 5 | 6))
        {
            let sources = &hit.local_checks;
            let verified_contacts = hit.contact_checks.iter().all(|id| {
                checksums
                    .get(id)
                    .is_some_and(|digest| sources[format!("memory://{id}")] == digest.as_str())
            });
            let verified_docs = if hit.media_decision == 5 {
                corpus
                    .as_ref()
                    .is_some_and(|corpus| file_share::documentation_sources_match(corpus, sources))
            } else {
                !hit.contact_checks.is_empty()
            };
            hit.media_decision = i32::from(verified_contacts && verified_docs);
        }
        if !query.is_empty() {
            excerpt::hydrate(&mut current, &mut page.hits, query).await?;
        }
        Ok((current, mail, page))
    }
}

/// A managed item can reveal a revoked source through its title alone.
/// Use the same proof checks as browse and return the final authorized snapshot.
pub(super) async fn authorize_item(
    state: &AppState,
    actor: &Actor,
    headers: &HeaderMap,
    documentation: Option<&crate::app::documentation::Snapshots>,
    db: Snapshot,
    agent: i32,
    id: Uuid,
) -> Result<Snapshot, ApiError> {
    authorize_items(state, actor, headers, documentation, db, agent, &[id]).await
}

/// Check explicit resources together. A proof for one endpoint of a link
/// cannot be reused after a provider reopens the other endpoint's snapshot.
pub(super) async fn authorize_items(
    state: &AppState,
    actor: &Actor,
    headers: &HeaderMap,
    documentation: Option<&crate::app::documentation::Snapshots>,
    db: Snapshot,
    agent: i32,
    ids: &[Uuid],
) -> Result<Snapshot, ApiError> {
    let mut reader = Reader {
        kind: RecallKind::Internal,
        state,
        actor,
        headers,
        documentation,
        verified: Vec::new(),
    };
    let (db, admitted) = reader.admit_nodes(db, agent, ids, true).await?;
    if !ids.iter().all(|id| admitted.contains(id)) {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "Memory access denied.",
        ));
    }
    Ok(db)
}

/// Agenda entries still require the same live source proofs as a library page.
pub(super) async fn graph_nodes(
    state: &AppState,
    actor: &Actor,
    headers: &HeaderMap,
    documentation: Option<&crate::app::documentation::Snapshots>,
    db: Snapshot,
    agent: i32,
    ids: &[Uuid],
) -> Result<(Snapshot, Vec<Uuid>), ApiError> {
    let mut reader = Reader {
        kind: RecallKind::Internal,
        state,
        actor,
        headers,
        documentation,
        verified: Vec::new(),
    };
    reader.admit_nodes(db, agent, ids, false).await
}

impl Reader<'_> {
    async fn admit_nodes(
        &mut self,
        mut db: Snapshot,
        agent: i32,
        ids: &[Uuid],
        explicit: bool,
    ) -> Result<(Snapshot, Vec<Uuid>), ApiError> {
        if ids.is_empty() {
            return Ok((db, Vec::new()));
        }
        let input: BrowseRequest =
            serde_json::from_value(json!({"agent_id":agent,"limit":ids.len().min(500)}))
                .map_err(|_| ApiError::internal())?;
        let mut mail = authorize::lock_any(
            &mut db,
            self.actor.user.id,
            self.actor.role_id,
            MAIL,
        )
        .await?;
        let mut criteria = json!({
            "archive_accounts": crate::app::messenger::archived_accounts(
                &mut db, agent, self.state.encryption.as_deref(), &[],
            ).await?,
            "now": Utc::now(), "explicit_items":explicit, "kinds":[], "personal_subject":false,
            "exclude_managed":false, "exclude_topic":false, "exclude_agent":false,
            "exclude_temporal":false,
        });
        sqlx::query("SET LOCAL jit = off").execute(&mut *db).await?;
        let exact = (explicit && ids.len() == 1).then_some(ids[0]);
        (db, mail) = self
            .verify_archives(db, &input, exact, mail, &mut criteria)
            .await?;
        let mut admitted = Vec::new();
        for batch in ids.chunks(500) {
            criteria["graph_ids"] = json!(batch);
            let page;
            (db, mail, page) = self.page(db, mail, &input, &mut criteria, None).await?;
            check_media(&page.hits, self.headers)?;
            admitted.extend(
                page.hits
                    .iter()
                    .filter(|hit| hit.media_decision == 1)
                    .map(|hit| hit.id),
            );
        }
        Ok((db, admitted))
    }
}

async fn browse(
    State(state): State<AppState>,
    snapshots: Option<axum::Extension<crate::app::documentation::Snapshots>>,
    actor: Actor,
    headers: HeaderMap,
    input: Result<Json<BrowseRequest>, JsonRejection>,
) -> Result<Json<Value>, ApiError> {
    execute(&state, snapshots, &actor, &headers, input, None).await
}

pub(super) fn recall_input(mut input: Value) -> Option<BrowseRequest> {
    if !input["target_at"].is_null() {
        let target = &input["target_at"];
        if let Some(text) = target.as_str()
            && text.parse::<f64>().is_err()
            && !text.ends_with(['z', 'Z'])
            && !text.get(10..)?.contains(['+', '-'])
        {
            return None;
        }
        input["temporal"] = json!({"target_at":target,"lookahead_hours":0});
    }
    input["hybrid"] = json!(true);
    input["exclude_topic_projections"] = json!(true);
    let request: BrowseRequest = serde_json::from_value(input).ok()?;
    request.temporal_window(Utc::now(), 0).ok()?;
    request.validate().then_some(request)
}

pub(super) async fn recall(
    state: &AppState,
    snapshots: Option<axum::Extension<crate::app::documentation::Snapshots>>,
    actor: &Actor,
    headers: &HeaderMap,
    input: BrowseRequest,
    options: RecallOptions<'_>,
) -> Result<Vec<Value>, ApiError> {
    let Json(mut result) = execute(
        state,
        snapshots,
        actor,
        headers,
        Ok(Json(input)),
        Some(options),
    )
    .await?;
    result["hits"]
        .as_array_mut()
        .map(std::mem::take)
        .ok_or_else(ApiError::internal)
}

pub(super) struct RecallOptions<'a> {
    pub(super) semantic: Option<&'a str>,
    pub(super) candidates: i64,
    pub(super) kind: RecallKind,
}

async fn execute(
    state: &AppState,
    snapshots: Option<axum::Extension<crate::app::documentation::Snapshots>>,
    actor: &Actor,
    headers: &HeaderMap,
    input: Result<Json<BrowseRequest>, JsonRejection>,
    options: Option<RecallOptions<'_>>,
) -> Result<Json<Value>, ApiError> {
    let started = std::time::Instant::now();
    // Account validation and the archive lookup must see the same settings,
    // including for an empty query and a point-in-time calendar.
    let mut db = state
        .pool
        .begin_with("BEGIN ISOLATION LEVEL REPEATABLE READ")
        .await?;
    let kind = options.as_ref().map_or(RecallKind::Internal, |o| o.kind);
    let access = kind.authorize(&mut db, actor, headers, options.is_some()).await?;
    let Json(input) = input.map_err(|_| invalid(headers))?;
    if !input.validate() {
        return Err(invalid(headers));
    }
    access.require_agent(&mut db, input.agent_id, headers).await?;
    let hours = if input.temporal.as_ref().is_some_and(|filter| filter.lookahead_hours.is_none()) {
        let name = "MEMORY_TEMPORAL_LOOKAHEAD_HOURS";
        let defaults = params::stored_value_in(&mut *db, name).await?;
        params::normalized_runtime_value(name, defaults.as_deref())
            .and_then(|value| value.parse::<i64>().ok())
            .ok_or_else(ApiError::internal)?
    } else {
        0
    };
    let now = Utc::now();
    let window = input
        .temporal_window(now, hours)
        .map_err(|_| invalid(headers))?;
    let query = strip(&input.query);
    let semantic = options.as_ref().and_then(|o| o.semantic).unwrap_or(query);
    // A direct coordinate lookup must not embed the request or retrieve
    // unrelated memories, even in non-strict contact scope.
    let direct_contact = input.contact_item_id.filter(|_| {
        input.hybrid
            && lexical::contact_reference(query).1
            && lexical::contact_reference(semantic).1
    });
    let exact_id = direct_contact.or_else(|| lexical::identity(query));
    let ranked = input.hybrid && (!query.is_empty() || options.is_some()) && exact_id.is_none();
    let recall_query = input.recall_query.as_deref().filter(|_| !ranked);
    let original = recall_query.filter(|q| !q.is_empty()).unwrap_or(query);
    let references = lexical::identity(original)
        .map(|id| vec![id])
        .unwrap_or_else(|| lexical::references(original));
    let folded = lexical::fold(query);
    let missing_subject =
        ranked && input.contact_item_id.is_none() && lexical::personal_subject(&folded);
    let mut criteria = json!({
        "archive_accounts": crate::app::messenger::archived_accounts(
            &mut db, input.agent_id, state.encryption.as_deref(), &[],
        ).await?,
        "literal": (!query.is_empty()).then_some(recall_query.unwrap_or(query)),
        "folded": folded,
        "exact_id": exact_id,
        "hybrid_identity": input.hybrid && exact_id.is_some(),
        "reference_ids": references,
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
        "direct_contact": direct_contact.is_some(),
        "contact_self": input.contact_item_id.is_some() && lexical::contact_reference(original).0,
        "personal_subject": input.require_personal_subject || lexical::personal_subject(&lexical::fold(original)),
        "exclude_temporal": input.exclude_temporal,
        "exclude_topic": input.exclude_topic_projections,
        "exclude_agent": input.exclude_agent_projections,
        "exclude_managed": input.exclude_source_managed,
    });
    if let Some(options) = &options {
        criteria["recall_only"] = json!(true);
        criteria["candidate_limit"] = json!(options.candidates);
    }
    if let Some(value) = recall_query.filter(|_| !query.is_empty() && exact_id.is_none()) {
        hybrid::lexical_prefixes(&mut criteria, value);
    }
    sqlx::query("SET LOCAL jit = off").execute(&mut *db).await?;
    let mut reader = Reader {
        kind,
        verified: Vec::new(),
        state,
        actor,
        headers,
        documentation: snapshots.as_ref().map(|extension| &extension.0),
    };
    let mut mail = access.mail;
    if direct_contact.is_none() && (!missing_subject || window.is_some()) {
        (db, mail) = reader
            .verify_archives(db, &input, exact_id, mail, &mut criteria)
            .await?;
    }
    let period = (ranked && (options.is_none() || window.is_none()))
        .then(|| chronology::parse(query, now))
        .flatten();
    let dated = period.is_some();
    if options.is_some() && (dated || exact_id.is_some()) {
        criteria["topic_context"] = Value::Null;
    }
    let recall = if missing_subject {
        // Personal recall requires a known contact before querying a model.
        // Independent calendar matches still participate in the final page.
        criteria["ranked"] = json!([]);
        None
    } else if let Some(period) = period {
        let (current, permission, recall) =
            chronology::recall(&reader, db, &mut criteria, mail, &input, period).await?;
        db = current;
        mail = permission;
        Some(recall)
    } else if ranked {
        // A Topic supplies a second candidate window. Contact and explicit
        // filters remain in both windows and in the final library admission.
        let mut global = criteria.clone();
        global["topic_context"] = Value::Null;
        let prepared = if query.is_empty() {
            Err("empty_query")
        } else {
            semantic::prepare(&mut db, input.agent_id, &global, mail, semantic).await
        };
        // Release all locks before contacting the embedding service. A failed
        // model lookup may also have left the read transaction aborted.
        db.rollback().await?;
        let probe = match prepared {
            Ok(model) => model.embed(state.encryption.as_deref()).await,
            Err(reason) => Err(reason),
        };
        (db, mail) = reader.reopen(input.agent_id, &mut criteria).await?;
        global["archive_accounts"] = criteria["archive_accounts"].clone();
        criteria["now"] = json!(Utc::now());
        let (search, mut scoped) = hybrid::lexical_request(&input, &global);
        let (current, permission, page) = reader.page(db, mail, &search, &mut scoped, None).await?;
        db = current;
        mail = permission;
        criteria["now"] = scoped["now"].clone();
        criteria["archive_accounts"] = scoped["archive_accounts"].clone();
        global["archive_accounts"] = scoped["archive_accounts"].clone();
        let topic = match (input.topic_item_id, &probe) {
            (Some(id), _) => Some((id, 1.0)),
            (None, Ok(probe)) => {
                let mut savepoint = db.begin().await?;
                let topic = probe
                    .inferred_topic(&mut savepoint, input.agent_id, &global, mail)
                    .await;
                savepoint.rollback().await?;
                topic.unwrap_or_default()
            }
            _ => None,
        };
        let thematic = if let Some((topic, affinity)) = topic {
            scoped["topic_context"] = json!(topic);
            let (current, permission, page) =
                reader.page(db, mail, &search, &mut scoped, None).await?;
            db = current;
            mail = permission;
            criteria["now"] = scoped["now"].clone();
            criteria["archive_accounts"] = scoped["archive_accounts"].clone();
            Some((topic, affinity, page))
        } else {
            None
        };
        Some(
            hybrid::recall(
                &mut db,
                &input,
                &mut criteria,
                mail,
                page,
                thematic,
                probe,
                headers,
            )
            .await?,
        )
    } else {
        None
    };
    // A caller-supplied recall_query never influences candidate retrieval in
    // hybrid mode. The final library scope still applies the original filters.
    if ranked && let Some(original) = input.recall_query.as_deref().filter(|q| !q.is_empty()) {
        criteria["personal_subject"] = json!(
            input.require_personal_subject || lexical::personal_subject(&lexical::fold(original))
        );
        criteria["contact_self"] =
            json!(input.contact_item_id.is_some() && lexical::contact_reference(original).0);
    }
    if options.is_some() {
        // A Topic supplies a ranking bonus. Only filter_topic_item_id is
        // mandatory in recall. Recheck the ranked versions under live rights.
        criteria["topic_context"] = Value::Null;
        db.rollback().await?;
        (db, mail) = reader.reopen(input.agent_id, &mut criteria).await?;
        criteria["now"] = json!(Utc::now());
    }
    let calendar = match window.as_ref().filter(|window| window.start != window.end) {
        Some(window) => Some(scan_calendar(&mut db, &input, &criteria, mail, window).await?),
        None => None,
    };
    let calendar_slots = calendar.as_ref().map(|page| page.slots.as_slice());
    let (db, _, page) = reader
        .page(db, mail, &input, &mut criteria, calendar_slots)
        .await?;
    db.commit().await?;
    let total = calendar.as_ref().map_or(page.total, |scan| scan.total);
    let mut candidates = page.hits.0;
    if let Some(recall) = &recall {
        for candidate in &mut candidates {
            // A calendar hit may have the same ID as a recalled passage,
            // but only a version-matched ranking gets a positive score.
            if candidate.hit["score"]
                .as_f64()
                .is_some_and(|score| score > 0.0)
                && let Some(text) = recall.passages.get(&candidate.id)
            {
                candidate.hit["excerpt"] = json!(text);
            }
        }
    }
    let mut hits = admitted_hits(candidates, headers)?;
    if options.is_some() && dated {
        let dates: BTreeMap<_, _> = criteria["ranked"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|row| Some((row["id"].as_str()?, row["event_date"].as_str()?)))
            .collect();
        for hit in &mut hits {
            if let Some(date) = hit["item"]["id"].as_str().and_then(|id| dates.get(id)) {
                hit["event_date"] = json!(date);
            }
        }
    }
    if !missing_subject && (options.is_some() || (input.hybrid && !query.is_empty())) {
        let reason = recall.as_ref().and_then(|r| r.degradation)
            .filter(|reason| *reason != "empty_query");
        let hybrid = ranked && !dated && !query.is_empty()
            && matches!(reason, None | Some("semantic_index_partial"));
        // Browse paginates a separate calendar union after recall. Count the
        // ranked candidates for that branch, not the combined page.
        let count = if options.is_some() {
            hits.len()
        } else {
            criteria["ranked"].as_array().map_or(hits.len(), Vec::len)
        };
        super::metrics::observe(started, count, hybrid, reason, kind);
    }
    Ok(Json(json!({
        "query": query,
        "temporal_window": window,
        "hits": hits,
        "total": total,
        "has_more": input.offset.saturating_add(input.limit) < total,
        "recall_truncated": recall.as_ref().is_some_and(|r| r.truncated),
        "degradation_reason": recall.and_then(|r| r.degradation),
    })))
}

/// List visible neighbors without applying recall dates or returning their
/// contents. Links, unlike the item itself, use the SQL source policy only.
pub(super) async fn visible_neighbors(
    db: &mut Snapshot,
    state: &AppState,
    actor: &Actor,
    agent: i32,
    item: Uuid,
    neighbors: &[Uuid],
) -> Result<std::collections::HashSet<Uuid>, ApiError> {
    let accounts =
        crate::app::messenger::archived_accounts(&mut *db, agent, state.encryption.as_deref(), &[])
            .await?;
    let mail = authorize::lock_any(
        db,
        actor.user.id,
        actor.role_id,
        MAIL,
    )
    .await?;
    sqlx::query("SET LOCAL jit = off")
        .execute(&mut **db)
        .await?;
    let sql = selection_statement(
        "/* browse selection */
         SELECT id FROM memory_nodes m
         WHERE id=ANY($3::uuid[]) AND id<>$4 AND NOT requires_source_check
           AND (m.managed_source_kind IS DISTINCT FROM 'file_catalogue'
                OR EXISTS (SELECT FROM catalogue WHERE node_id=m.id))
         UNION ALL
         SELECT r.id FROM document_refs r JOIN public.memory_items m ON m.id=r.id
         WHERE r.id=ANY($3::uuid[]) AND r.id<>$4 AND NOT r.requires_source_check
           AND r.node_kind='document' AND m.node_kind='document' AND m.deleted_at IS NULL",
    );
    let visible: Vec<Uuid> = sqlx::query_scalar(sqlx::AssertSqlSafe(sql.as_str()))
        .bind(agent)
        .bind(json!({"archive_accounts":accounts}))
        .bind(neighbors)
        .bind(item)
        .bind(mail)
        .bind(None::<&[Uuid]>)
        .bind(json!([]))
        .fetch_all(&mut **db)
        .await?;
    Ok(visible.into_iter().collect())
}
