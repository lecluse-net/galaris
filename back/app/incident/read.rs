use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::value::RawValue;
use sqlx::{FromRow, PgConnection, Row, postgres::PgRow, types::Json};
use std::sync::LazyLock;
use uuid::Uuid;

#[derive(Deserialize, Serialize, FromRow)]
pub(super) struct Pattern {
    id: Uuid,
    fingerprint: String,
    fingerprint_version: i32,
    kind: String,
    category: String,
    title: String,
    status: String,
    occurrence_count: i32,
    first_seen_at: DateTime<Utc>,
    last_seen_at: DateTime<Utc>,
    diagnosis: String,
    root_cause: String,
    remediation: String,
    fixed_by_commit: String,
    regression_test: String,
    resolved_at: Option<DateTime<Utc>>,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
}

#[derive(Serialize, FromRow)]
pub(super) struct Incident {
    id: Uuid,
    pattern_id: Uuid,
    #[serde(skip_serializing_if = "Option::is_none")]
    pattern_status: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pattern_occurrence_count: Option<i32>,
    causal_incident_id: Option<Uuid>,
    idempotency_key: String,
    kind: String,
    category: String,
    phase: String,
    severity: String,
    error_type: String,
    error_code: Option<String>,
    error_message: String,
    retryable: Option<bool>,
    attempt_number: Option<i32>,
    retry_limit: Option<i32>,
    will_retry: Option<bool>,
    recovered_at: Option<DateTime<Utc>>,
    work_id: Option<Uuid>,
    work_attempt_id: Option<Uuid>,
    llm_call_id: Option<Uuid>,
    conversation_round_id: Option<Uuid>,
    process_run_id: Option<Uuid>,
    agent_id: Option<i32>,
    run_uuid: Option<Uuid>,
    driver_code: Option<String>,
    provider_code: Option<String>,
    model_code: Option<String>,
    tool_name: Option<String>,
    tool_call_external_id: Option<String>,
    occurred_at: DateTime<Utc>,
    created_at: DateTime<Utc>,
}

#[derive(Serialize, FromRow)]
pub(super) struct Summary {
    id: Uuid,
    kind: String,
    recovered_at: Option<DateTime<Utc>>,
    occurred_at: DateTime<Utc>,
}

#[derive(Serialize, FromRow)]
pub(super) struct Detail {
    #[sqlx(flatten)]
    #[serde(flatten)]
    incident: Incident,
    #[serde(skip_serializing_if = "Option::is_none")]
    pattern: Option<Json<Pattern>>,
    trace_schema_version: String,
    trace: Json<Box<RawValue>>,
    redacted_fields: Json<Vec<String>>,
    truncated_fields: Json<Vec<String>>,
    trace_content_hash: String,
    trace_byte_size: i32,
}

#[derive(Serialize)]
pub(super) struct Page<T> {
    items: Vec<T>,
    total: i64,
    page: i64,
    page_size: i64,
}

// The totals row survives a page beyond the last result. Decode only real
// records, without aggregating error messages or trace data into JSON.
fn page_item<T: for<'r> FromRow<'r, PgRow>>(
    row: PgRow,
) -> Result<(i64, Option<T>), sqlx::Error> {
    let item = row
        .try_get::<Option<Uuid>, _>("id")?
        .map(|_| T::from_row(&row))
        .transpose()?;
    Ok((row.try_get("total")?, item))
}

impl<T> Page<T> {
    fn from_rows(rows: Vec<(i64, Option<T>)>, page: i64, page_size: i64) -> Self {
        Self {
            total: rows.first().map_or(0, |row| row.0),
            items: rows.into_iter().filter_map(|row| row.1).collect(),
            page,
            page_size,
        }
    }
}

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum ReviewStatus {
    New,
    Triaged,
    FixPlanned,
    Resolved,
    Ignored,
    Regression,
}

impl ReviewStatus {
    fn as_str(self) -> &'static str {
        match self {
            Self::New => "new",
            Self::Triaged => "triaged",
            Self::FixPlanned => "fix_planned",
            Self::Resolved => "resolved",
            Self::Ignored => "ignored",
            Self::Regression => "regression",
        }
    }
}

#[derive(Deserialize)]
pub(super) struct Review {
    status: Option<ReviewStatus>,
    diagnosis: Option<String>,
    root_cause: Option<String>,
    remediation: Option<String>,
    fixed_by_commit: Option<String>,
    regression_test: Option<String>,
}

impl Review {
    pub(super) fn validate(&self) -> bool {
        [&self.diagnosis, &self.root_cause, &self.remediation]
            .into_iter()
            .flatten()
            .all(|text| !text.contains('\0'))
            && [(&self.fixed_by_commit, 200), (&self.regression_test, 500)]
                .into_iter()
                .all(|(value, limit)| {
                    value.as_ref().is_none_or(|value| {
                        !value.contains('\0') && value.chars().take(limit + 1).count() <= limit
                    })
                })
    }

    fn is_empty(&self) -> bool {
        self.status.is_none()
            && self.diagnosis.is_none()
            && self.root_cause.is_none()
            && self.remediation.is_none()
            && self.fixed_by_commit.is_none()
            && self.regression_test.is_none()
    }
}

const INCIDENT_FIELDS: &str = "i.id, i.pattern_id, p.status AS pattern_status,
    p.occurrence_count AS pattern_occurrence_count, i.causal_incident_id, i.idempotency_key,
    i.kind, i.category, i.phase, i.severity, i.error_type, i.error_code, i.error_message,
    i.retryable, i.attempt_number, i.retry_limit, i.will_retry, i.recovered_at,
    i.work_id, i.work_attempt_id, i.llm_call_id, i.conversation_round_id, i.process_run_id,
    i.agent_id, i.run_uuid, i.driver_code,
    CASE i.provider_code WHEN 'openai-codex' THEN 'openai-chatgpt' ELSE i.provider_code END AS provider_code,
    i.model_code, i.tool_name,
    i.tool_call_external_id, i.occurred_at, i.created_at";

const PATTERN_FIELDS: &str = "id, fingerprint, fingerprint_version, kind, category, title,
    status, occurrence_count, first_seen_at, last_seen_at, diagnosis, root_cause,
    remediation, fixed_by_commit, regression_test, resolved_at, created_at, updated_at";

const INCIDENT_FILTERS: &str = "($1::text IS NULL OR i.kind = $1)
    AND ($2::text IS NULL OR i.category = $2)
    AND ($3::bool IS NULL OR (i.recovered_at IS NOT NULL) = $3)
    AND ($4::text IS NULL OR i.error_message ILIKE $4 OR i.error_type ILIKE $4
        OR i.tool_name ILIKE $4 OR i.provider_code ILIKE $4 OR i.model_code ILIKE $4
        OR (i.provider_code='openai-codex' AND 'openai-chatgpt' ILIKE $4))
    AND ($5::int[] IS NULL OR i.agent_id = ANY($5))
    AND ($6::timestamptz IS NULL OR i.occurred_at >= $6)
    AND ($7::timestamptz IS NULL OR i.occurred_at <= $7)";

const PATTERN_FILTERS: &str = "($1::text IS NULL OR kind = $1)
    AND ($2::text IS NULL OR status = $2)
    AND ($3::text IS NULL OR title ILIKE $3 OR diagnosis ILIKE $3
        OR root_cause ILIKE $3 OR remediation ILIKE $3)";

#[derive(Default)]
pub(super) struct Filters<'a> {
    pub kind: Option<&'a str>,
    pub category: Option<&'a str>,
    pub recovered: Option<bool>,
    pub search: Option<&'a str>,
    pub agent_ids: Option<&'a [i32]>,
    pub occurred_from: Option<DateTime<Utc>>,
    pub occurred_until: Option<DateTime<Utc>>,
}

pub(super) async fn incidents(
    db: &mut PgConnection,
    page: i64,
    page_size: i64,
    filters: Filters<'_>,
) -> Result<Page<Incident>, sqlx::Error> {
    // A personal/team inspection must never read cross-agent pattern data.
    static QUERY: LazyLock<String> = LazyLock::new(|| format!(
        "SELECT t.total,page.* FROM (
            SELECT count(*) AS total FROM public.failure_incidents i WHERE {INCIDENT_FILTERS}
         ) t LEFT JOIN (
            SELECT {INCIDENT_FIELDS} FROM public.failure_incidents i
            LEFT JOIN public.failure_patterns p ON p.id=i.pattern_id AND $5::int[] IS NULL
            WHERE {INCIDENT_FILTERS}
            ORDER BY i.occurred_at DESC,i.id DESC LIMIT $8 OFFSET $9
         ) page ON true ORDER BY page.occurred_at DESC,page.id DESC"
    ));
    let rows = sqlx::query(QUERY.as_str())
        .bind(filters.kind)
        .bind(filters.category)
        .bind(filters.recovered)
        .bind(needle(filters.search))
        .bind(filters.agent_ids)
        .bind(filters.occurred_from)
        .bind(filters.occurred_until)
        .bind(page_size)
        .bind(offset(page, page_size))
        .try_map(page_item::<Incident>)
        .fetch_all(db)
        .await?;
    Ok(Page::from_rows(rows, page, page_size))
}

pub(super) async fn recent(
    db: &mut PgConnection,
    page_size: i64,
) -> Result<Page<Summary>, sqlx::Error> {
    let rows = sqlx::query(
        "SELECT id,kind,recovered_at,occurred_at,
                (SELECT count(*) FROM public.failure_incidents) AS total
         FROM public.failure_incidents ORDER BY occurred_at DESC,id DESC LIMIT $1",
    )
    .bind(page_size)
    .try_map(page_item::<Summary>)
    .fetch_all(db)
    .await?;
    Ok(Page::from_rows(rows, 1, page_size))
}

pub(super) async fn detail(
    db: &mut PgConnection,
    id: Uuid,
    agent_ids: Option<&[i32]>,
) -> Result<Option<Detail>, sqlx::Error> {
    static QUERY: LazyLock<String> = LazyLock::new(|| format!(
        "SELECT {INCIDENT_FIELDS}, CASE WHEN p.id IS NOT NULL THEN to_jsonb(p) END AS pattern, t.schema_version AS trace_schema_version,
           t.payload AS trace, t.redacted_fields, t.truncated_fields, t.content_hash AS trace_content_hash,
           t.byte_size AS trace_byte_size
         FROM public.failure_incidents i
         LEFT JOIN public.failure_patterns p ON p.id=i.pattern_id AND $2::int[] IS NULL
         JOIN public.failure_incident_traces t ON t.incident_id = i.id
         WHERE i.id = $1 AND ($2::int[] IS NULL OR i.agent_id = ANY($2))"
    ));
    sqlx::query_as(QUERY.as_str())
        .bind(id)
        .bind(agent_ids)
        .fetch_optional(db)
        .await
}

pub(super) async fn patterns(
    db: &mut PgConnection,
    page: i64,
    page_size: i64,
    kind: Option<&str>,
    status: Option<&str>,
    search: Option<&str>,
) -> Result<Page<Pattern>, sqlx::Error> {
    static QUERY: LazyLock<String> = LazyLock::new(|| format!(
        "SELECT t.total,page.* FROM (
            SELECT count(*) AS total FROM public.failure_patterns WHERE {PATTERN_FILTERS}
         ) t LEFT JOIN (
            SELECT {PATTERN_FIELDS} FROM public.failure_patterns WHERE {PATTERN_FILTERS}
            ORDER BY last_seen_at DESC,id DESC LIMIT $4 OFFSET $5
         ) page ON true ORDER BY page.last_seen_at DESC,page.id DESC"
    ));
    let rows = sqlx::query(QUERY.as_str())
        .bind(kind)
        .bind(status)
        .bind(needle(search))
        .bind(page_size)
        .bind(offset(page, page_size))
        .try_map(page_item::<Pattern>)
        .fetch_all(db)
        .await?;
    Ok(Page::from_rows(rows, page, page_size))
}

pub(super) async fn review(
    db: &mut PgConnection,
    id: Uuid,
    review: Review,
) -> Result<Option<Pattern>, sqlx::Error> {
    if review.is_empty() {
        static GET: LazyLock<String> = LazyLock::new(|| format!(
            "SELECT {PATTERN_FIELDS} FROM public.failure_patterns WHERE id = $1"
        ));
        return sqlx::query_as(GET.as_str()).bind(id).fetch_optional(db).await;
    }
    // Serialize the decision with a simultaneous capture reopening a pattern.
    // Repeating a resolution renews its date. Other unchanged edits just read.
    static UPDATE: LazyLock<String> = LazyLock::new(|| format!(
        "WITH existing AS MATERIALIZED (
           SELECT {PATTERN_FIELDS} FROM public.failure_patterns WHERE id=$1 FOR UPDATE
         ), changed AS (
           UPDATE public.failure_patterns SET
             status = COALESCE($2::text, status),
             diagnosis = COALESCE($3, diagnosis), root_cause = COALESCE($4, root_cause),
             remediation = COALESCE($5, remediation), fixed_by_commit = COALESCE($6, fixed_by_commit),
             regression_test = COALESCE($7, regression_test),
             resolved_at = CASE WHEN $2 = 'resolved' THEN now()
                                WHEN $2 IS NOT NULL THEN NULL ELSE resolved_at END,
             updated_at = now()
           WHERE id IN (SELECT id FROM existing WHERE
                  ($2 IS NOT NULL AND ($2 IS DISTINCT FROM status OR $2 = 'resolved' OR resolved_at IS NOT NULL))
               OR ($3 IS NOT NULL AND $3 IS DISTINCT FROM diagnosis)
               OR ($4 IS NOT NULL AND $4 IS DISTINCT FROM root_cause)
               OR ($5 IS NOT NULL AND $5 IS DISTINCT FROM remediation)
               OR ($6 IS NOT NULL AND $6 IS DISTINCT FROM fixed_by_commit)
               OR ($7 IS NOT NULL AND $7 IS DISTINCT FROM regression_test))
           RETURNING {PATTERN_FIELDS}
         )
         SELECT * FROM changed UNION ALL SELECT * FROM existing WHERE NOT EXISTS (SELECT FROM changed)"
    ));
    sqlx::query_as(UPDATE.as_str())
        .bind(id)
        .bind(review.status.map(ReviewStatus::as_str))
        .bind(review.diagnosis)
        .bind(review.root_cause)
        .bind(review.remediation)
        .bind(review.fixed_by_commit)
        .bind(review.regression_test)
        .fetch_optional(db)
        .await
}

async fn lock_for_purge(db: &mut PgConnection) -> Result<(), sqlx::Error> {
    // Serialize against a writer inserting the pattern before inserting its incident.
    sqlx::query("LOCK TABLE public.failure_patterns IN SHARE ROW EXCLUSIVE MODE")
        .execute(db)
        .await?;
    Ok(())
}

pub(super) async fn purge(db: &mut PgConnection) -> Result<(), sqlx::Error> {
    lock_for_purge(db).await?;
    // Trace rows follow the incident FK's ON DELETE CASCADE.
    sqlx::query("DELETE FROM public.failure_incidents")
        .execute(&mut *db)
        .await?;
    sqlx::query("DELETE FROM public.failure_patterns")
        .execute(db)
        .await?;
    Ok(())
}

pub(super) async fn purge_pattern(db: &mut PgConnection, id: Uuid) -> Result<(), sqlx::Error> {
    lock_for_purge(db).await?;
    // Trace rows follow the incident FK's ON DELETE CASCADE.
    sqlx::query("DELETE FROM public.failure_incidents WHERE pattern_id = $1")
        .bind(id)
        .execute(&mut *db)
        .await?;
    sqlx::query("DELETE FROM public.failure_patterns WHERE id = $1")
        .bind(id)
        .execute(db)
        .await?;
    Ok(())
}

fn needle(search: Option<&str>) -> Option<String> {
    search
        .filter(|value| !value.is_empty())
        .map(|value| format!("%{}%", value.trim()))
}

fn offset(page: i64, size: i64) -> i64 {
    (page - 1).saturating_mul(size)
}
