//! Data Document lifecycle. The Dataset compatibility layer only supplies HTTP bindings.

use axum::http::{HeaderMap, StatusCode};
use chrono::{DateTime, Utc};
use serde::Serialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use sqlx::{PgConnection, Postgres, Transaction};
use uuid::Uuid;

use crate::core::{
    authorize,
    http::{ApiError, AppState},
    params::stored_value_in,
    user::{Actor, lock_account_sharing},
    websocket,
};

mod codec;
mod library;
pub(in crate::app::document) mod native_edit;
pub(crate) mod organization;
pub(super) mod revisions;
pub(crate) mod sharing_reads;

pub(crate) use library::{Library, list};
pub(super) use native_edit::routes as native_edit_routes;
#[cfg(test)]
pub(crate) use revisions::drain_for_test;
pub(crate) use revisions::serve;

pub(crate) const READ: &[&str] = &[
    "DOCUMENT_ACCESS",
    "DOCUMENT_EDIT",
    "DOCUMENT_ADMIN",
    "DATASET_READ",
    "DATASET_EDIT",
    "DATASET_ADMIN",
];
pub(crate) const EDIT: &[&str] = &[
    "DOCUMENT_EDIT",
    "DOCUMENT_ADMIN",
    "DATASET_EDIT",
    "DATASET_ADMIN",
];
const ADMIN: &[&str] = &["DOCUMENT_ADMIN", "DATASET_ADMIN"];
const MAX_SOURCE_DEFAULT: usize = 100_000_000;

#[derive(Debug, Serialize, sqlx::FromRow)]
pub(crate) struct Dataset {
    id: Uuid,
    uri: String,
    title: String,
    topic_id: Option<Uuid>,
    revision: i32,
    lock_version: i32,
    owner_agent_id: Option<i32>,
    owner_user_id: Option<i32>,
    global_access: i32,
    group_access: i32,
    keywords: Value,
    metadata: Value,
    read_only: bool,
    size: i64,
    checksum: String,
    summary_content: Option<String>,
    summary_pending: bool,
    summary_media_type: String,
    can_write: bool,
    can_manage: bool,
    can_delete: bool,
    created_at: DateTime<Utc>,
    updated_at: Option<DateTime<Utc>>,
    content: String,
    #[serde(skip)]
    share_id: Uuid,
    #[serde(skip)]
    deletion_protected: bool,
}

#[derive(Default)]
pub(crate) struct Metadata {
    pub title: Option<String>,
    pub keywords: Option<Vec<String>>,
    pub summary: Option<Option<String>>,
    pub read_only: Option<bool>,
}

impl Metadata {
    fn is_empty(&self) -> bool {
        self.title.is_none()
            && self.keywords.is_none()
            && self.summary.is_none()
            && self.read_only.is_none()
    }

    fn only_read_only(&self) -> bool {
        self.title.is_none() && self.keywords.is_none() && self.summary.is_none()
    }
}

pub(crate) struct ContentEdit {
    pub source: String,
    pub expected_revision: i32,
    pub expected_lock_version: Option<i32>,
    pub metadata: Metadata,
}

pub(crate) fn invalid(message: impl Into<String>) -> ApiError {
    ApiError::new(StatusCode::UNPROCESSABLE_ENTITY, message)
}

fn unavailable() -> ApiError {
    ApiError::new(StatusCode::NOT_FOUND, "Dataset not found or unavailable")
}

fn conflict(message: &'static str) -> ApiError {
    ApiError::new(StatusCode::CONFLICT, message)
}

fn forbidden(message: &'static str) -> ApiError {
    ApiError::new(StatusCode::FORBIDDEN, message)
}

// Encoded bytes round-trip JSON control characters and escaped non-ASCII.
// The decoded source's byte quota is checked separately before any mutation.
pub(crate) async fn request_limit(db: &sqlx::PgPool) -> Result<usize, ApiError> {
    Ok(
        source_limit(stored_value_in(db, "MEMORY_RESOURCE_MAX_BYTES").await?)
            .saturating_mul(6)
            .saturating_add(512 * 1024),
    )
}

fn source_limit(value: Option<String>) -> usize {
    value
        .and_then(|value| value.parse::<usize>().ok())
        .filter(|value| *value >= 1024)
        .unwrap_or(MAX_SOURCE_DEFAULT)
}

async fn validate_source(db: &mut PgConnection, source: &str) -> Result<String, ApiError> {
    let quota = source_limit(stored_value_in(db, "MEMORY_RESOURCE_MAX_BYTES").await?);
    if source.len() > quota {
        return Err(invalid(format!(
            "Document exceeds the configured {quota}-byte resource quota"
        )));
    }
    // PostgreSQL TEXT cannot contain NUL; escaped JSON \\u0000 remains legal.
    if source.contains('\0') {
        return Err(invalid("Dataset requires valid UTF-8 JSON"));
    }
    codec::validate(source).map_err(invalid)?;
    super::summary_source::canonical_data(source).map_err(invalid)
}

fn validated_title(value: &str) -> Result<&str, ApiError> {
    let title = value.trim();
    if title.is_empty() || value.chars().count() > 500 || title.contains('\0') {
        return Err(invalid(
            "A Dataset requires a title of at most 500 characters",
        ));
    }
    Ok(title)
}

async fn transaction(
    state: &AppState,
    actor: &Actor,
    headers: &HeaderMap,
    write: bool,
) -> Result<Transaction<'static, Postgres>, ApiError> {
    let codes = if write { EDIT } else { READ };
    scoped_transaction(state, actor, headers, codes, write).await
}

pub(super) async fn scoped_transaction(
    state: &AppState,
    actor: &Actor,
    headers: &HeaderMap,
    codes: &[&str],
    write: bool,
) -> Result<Transaction<'static, Postgres>, ApiError> {
    authorize::require_any(&state.pool, actor, headers, codes).await?;
    let mut tx = state.pool.begin().await?;
    if write {
        // Same order as Document summary/Share: sharing, actor, then resource.
        lock_account_sharing(&mut tx).await?;
        if actor.web_session {
            actor.lock_web_session(&mut tx, headers).await?;
        }
    } else {
        sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ")
            .execute(&mut *tx)
            .await?;
    }
    if !authorize::lock_any(&mut tx, actor.user.id, actor.role_id, codes).await? {
        return Err(forbidden("Dataset access denied"));
    }
    Ok(tx)
}

async fn record(
    tx: &mut Transaction<'_, Postgres>,
    actor: &Actor,
    id: Uuid,
    lock: bool,
) -> Result<Dataset, ApiError> {
    if lock {
        sqlx::query("SELECT d.id FROM public.documents d JOIN public.share_configs s ON s.id=d.share_id
           WHERE d.id=$1 AND d.document_format='data' AND d.deleted_at IS NULL AND s.deleted_at IS NULL
           FOR UPDATE OF d,s")
            .bind(id).fetch_optional(&mut **tx).await?.ok_or_else(unavailable)?;
    }
    let (all_agents, admin) = access_scope(tx, actor, lock).await?;
    sqlx::query_as(concat!(
        include_str!("access.sql"),
        include_str!("data_lifecycle/authorized.sql"),
        include_str!("data_lifecycle/record.sql")
    ))
    .bind(id)
    .bind(actor.user.id)
    .bind(None::<i32>)
    .bind(false) // a Data compatibility route can never read an orphan Process
    .bind(all_agents)
    .bind(true)
    .bind(admin)
    .fetch_optional(&mut **tx)
    .await?
    .ok_or_else(unavailable)
}

async fn access_scope(
    tx: &mut Transaction<'_, Postgres>,
    actor: &Actor,
    lock: bool,
) -> Result<(bool, bool), ApiError> {
    let all_agents = if lock {
        authorize::lock_any(tx, actor.user.id, actor.role_id, &["AGENT_MANAGE_ALL"]).await?
    } else {
        authorize::check_any_in(&mut **tx, actor, &["AGENT_MANAGE_ALL"]).await?
    };
    let admin = if lock {
        authorize::lock_any(tx, actor.user.id, actor.role_id, ADMIN).await?
    } else {
        authorize::check_any_in(&mut **tx, actor, ADMIN).await?
    };
    Ok((all_agents, admin))
}

pub(crate) async fn create(
    state: &AppState,
    actor: &Actor,
    headers: &HeaderMap,
    title: String,
    content: String,
    owner_agent_id: Option<i32>,
) -> Result<Dataset, ApiError> {
    let mut tx = transaction(state, actor, headers, true).await?;
    let title = validated_title(&title)?;
    let normalized = validate_source(&mut tx, &content).await?;
    if let Some(owner) = owner_agent_id {
        if owner < 1 {
            return Err(invalid("Invalid Dataset owner"));
        }
        super::create::lock_managed_agent(&mut tx, actor, owner).await?;
    }
    let id = super::create::persist_data(&mut tx, actor, owner_agent_id, title, &content).await?;
    let min_chars = summary_min_chars(&mut tx).await?;
    if normalized.chars().count() > min_chars {
        sqlx::query("UPDATE public.documents SET summary_pending=true WHERE id=$1")
            .bind(id)
            .execute(&mut *tx)
            .await?;
    }
    let output = record(&mut tx, actor, id, false).await?;
    tx.commit().await?;
    Ok(output)
}

pub(crate) async fn read(
    state: &AppState,
    actor: &Actor,
    headers: &HeaderMap,
    id: Uuid,
) -> Result<Dataset, ApiError> {
    let mut tx = transaction(state, actor, headers, false).await?;
    let output = record(&mut tx, actor, id, false).await?;
    tx.commit().await?;
    Ok(output)
}

pub(crate) async fn save(
    state: &AppState,
    actor: &Actor,
    headers: &HeaderMap,
    id: Uuid,
    input: ContentEdit,
) -> Result<Dataset, ApiError> {
    validate_revision(input.expected_revision)?;
    let mut tx = transaction(state, actor, headers, true).await?;
    let mut current = record(&mut tx, actor, id, true).await?;
    check_write(
        &current,
        input.expected_revision,
        input.expected_lock_version,
    )?;
    if let Some(title) = &input.metadata.title {
        validated_title(title)?;
    }
    let mut metadata = input.metadata;
    if metadata.title.as_deref() == Some(current.title.as_str()) {
        metadata.title = None;
    }
    let changed = replace(&mut tx, actor, &mut current, &input.source).await?;
    let edited = apply_metadata(&mut tx, actor, &current, metadata).await?;
    outcome(tx, actor, id, changed || edited, edited).await
}

fn validate_revision(revision: i32) -> Result<(), ApiError> {
    if revision < 1 {
        return Err(invalid("Invalid Dataset revision"));
    }
    Ok(())
}

fn check_write(current: &Dataset, expected: i32, version: Option<i32>) -> Result<(), ApiError> {
    if !current.can_write {
        return Err(unavailable());
    }
    if let Some(version) = version {
        validate_revision(version)?;
        if current.lock_version != version {
            return Err(conflict("Dataset metadata changed; reload before saving"));
        }
    }
    if current.revision != expected {
        return Err(conflict("Read the current Dataset revision before writing"));
    }
    Ok(())
}

async fn summary_min_chars(db: &mut PgConnection) -> Result<usize, ApiError> {
    Ok(stored_value_in(db, "DREAM_RESOURCE_SUMMARY_MIN_CHARS")
        .await?
        .and_then(|value| value.parse().ok())
        .unwrap_or(1000))
}

async fn replace(
    tx: &mut Transaction<'_, Postgres>,
    actor: &Actor,
    row: &mut Dataset,
    source: &str,
) -> Result<bool, ApiError> {
    replace_with_author(tx, actor, row, source, Some(actor.user.id)).await
}

async fn replace_with_author(
    tx: &mut Transaction<'_, Postgres>,
    actor: &Actor,
    row: &mut Dataset,
    source: &str,
    author_user: Option<i32>,
) -> Result<bool, ApiError> {
    let normalized = validate_source(tx, source).await?;
    if row.content == source {
        return Ok(false);
    }
    let bytes = i32::try_from(source.len()).unwrap_or(i32::MAX);
    reserve_budget(tx, actor.user.id, row.id, bytes).await?;
    let min_chars = summary_min_chars(tx).await?;
    let pending = normalized.chars().count() > min_chars
        && (row.summary_pending
            || row
                .summary_content
                .as_deref()
                .is_none_or(|value| value.trim().is_empty()));
    let (revision, updated_lock_version) = sqlx::query_as::<_, (i32, i32)>(
        "UPDATE public.documents SET provider_code='native',resource_id=$2,content=$3,content_hash=$4,
            storage_kind='text',file_id=NULL,size_bytes=$5,revision=revision+1,lock_version=lock_version+1,
            search_text=$3,thumbnail_id=NULL,summary_pending=$6,updated_by=$7,updated_at=clock_timestamp()
           WHERE id=$1 RETURNING revision, lock_version")
        .bind(row.id).bind(Uuid::new_v4().to_string()).bind(source)
        .bind(hex::encode(Sha256::digest(source))).bind(source.len() as i64).bind(pending)
        .bind(actor.user.id).fetch_one(&mut **tx).await?;
    revisions::stage(tx, row.id, revision, author_user).await?;
    row.revision = revision;
    row.lock_version = updated_lock_version;
    row.content = source.into();
    Ok(true)
}

async fn reserve_budget(
    db: &mut PgConnection,
    user: i32,
    id: Uuid,
    bytes: i32,
) -> Result<(), ApiError> {
    // The caller holds the source row. Document and Dataset operations share
    // this budget, including the legacy HTML app surface.
    if bytes > 4_000_000 {
        return Err(ApiError::new(
            StatusCode::TOO_MANY_REQUESTS,
            "Dataset write budget exhausted; retry after one minute",
        ));
    }
    let admitted = sqlx::query_scalar::<_, bool>(
        "INSERT INTO public.dataset_write_budgets(id,user_id,dataset_id,window_start,writes,bytes_written)
           VALUES($1,$2,$3,clock_timestamp(),1,$4)
         ON CONFLICT (user_id,dataset_id) DO UPDATE SET
           window_start=CASE WHEN dataset_write_budgets.window_start <= EXCLUDED.window_start - interval '60 seconds'
               THEN EXCLUDED.window_start ELSE dataset_write_budgets.window_start END,
           writes=CASE WHEN dataset_write_budgets.window_start <= EXCLUDED.window_start - interval '60 seconds'
               THEN 1 ELSE dataset_write_budgets.writes+1 END,
           bytes_written=CASE WHEN dataset_write_budgets.window_start <= EXCLUDED.window_start - interval '60 seconds'
               THEN EXCLUDED.bytes_written ELSE dataset_write_budgets.bytes_written+EXCLUDED.bytes_written END
         WHERE dataset_write_budgets.window_start <= EXCLUDED.window_start - interval '60 seconds'
            OR (dataset_write_budgets.writes < 30 AND dataset_write_budgets.bytes_written+EXCLUDED.bytes_written <= 4000000)
         RETURNING true")
        .bind(Uuid::new_v4()).bind(user).bind(id).bind(bytes).fetch_optional(db).await?;
    if admitted.is_none() {
        return Err(ApiError::new(
            StatusCode::TOO_MANY_REQUESTS,
            "Dataset write budget exhausted; retry after one minute",
        ));
    }
    Ok(())
}

pub(crate) async fn patch(
    state: &AppState,
    actor: &Actor,
    headers: &HeaderMap,
    id: Uuid,
    version: i32,
    values: Metadata,
) -> Result<Dataset, ApiError> {
    validate_revision(version)?;
    let mut tx = transaction(state, actor, headers, true).await?;
    let existing = record(&mut tx, actor, id, true).await?;
    if (!existing.can_write && !(existing.can_manage && values.only_read_only()))
        || (values.read_only.is_some() && !existing.can_manage)
    {
        return Err(forbidden("Dataset is read only"));
    }
    if version != existing.lock_version {
        return Err(conflict("Dataset changed; reload its metadata"));
    }
    let edited = apply_metadata(&mut tx, actor, &existing, values).await?;
    outcome(tx, actor, id, edited, edited).await
}

async fn apply_metadata(
    db: &mut PgConnection,
    actor: &Actor,
    row: &Dataset,
    values: Metadata,
) -> Result<bool, ApiError> {
    write_metadata(db, actor, row, values, true).await
}

async fn write_metadata(
    db: &mut PgConnection,
    actor: &Actor,
    row: &Dataset,
    values: Metadata,
    bump_lock: bool,
) -> Result<bool, ApiError> {
    if values.is_empty() {
        return Ok(false);
    }
    let title = values.title.as_deref().map(validated_title).transpose()?;
    let keywords = values
        .keywords
        .map(|values| {
            if values.len() > 100
                || values
                    .iter()
                    .any(|value| value.chars().count() > 200 || value.contains('\0'))
            {
                return Err(invalid("Invalid Dataset keywords"));
            }
            Ok(json!(values))
        })
        .transpose()?;
    let has_summary = values.summary.is_some();
    let summary = values.summary.as_ref().and_then(Option::as_deref);
    if summary.is_some_and(|value| value.chars().count() > 8000 || value.contains('\0')) {
        return Err(invalid(
            "A Dataset summary must contain at most 8000 characters",
        ));
    }
    let summary = summary.map(str::trim).filter(|value| !value.is_empty());
    let mut baseline = None;
    let mut pending = false;
    if has_summary {
        let normalized = super::summary_source::canonical_data(&row.content).map_err(invalid)?;
        pending = summary.is_none() && normalized.chars().count() > summary_min_chars(db).await?;
        baseline = Some(normalized);
    }
    let digest = hex::encode(Sha256::digest(summary.unwrap_or_default()));
    sqlx::query("UPDATE public.documents SET title=COALESCE($2,title),keywords=COALESCE($3,keywords),
        summary_content=CASE WHEN $4 THEN $5 ELSE summary_content END,
        summary_content_hash=CASE WHEN $4 THEN $6 ELSE summary_content_hash END,
        summary_resource_id=CASE WHEN $4 AND $5 IS NULL THEN '' WHEN $4 AND (summary_content_hash<>$6 OR summary_resource_id='') THEN $7 ELSE summary_resource_id END,
        summary_media_type=CASE WHEN $4 THEN 'text/plain' ELSE summary_media_type END,
        summary_size_bytes=CASE WHEN $4 THEN $8 ELSE summary_size_bytes END,
        summary_generated=CASE WHEN $4 THEN false ELSE summary_generated END,
        summary_source_text=CASE WHEN $4 THEN $9 ELSE summary_source_text END,
        summary_pending=CASE WHEN $4 THEN $10 ELSE summary_pending END,
        read_only=COALESCE($11,read_only),lock_version=lock_version+$13,updated_by=$12,updated_at=clock_timestamp()
        WHERE id=$1")
        .bind(row.id).bind(title).bind(keywords).bind(has_summary).bind(summary)
        .bind(digest).bind(Uuid::new_v4().to_string()).bind(summary.map_or(0, |value| value.len() as i64))
        .bind(baseline).bind(pending).bind(values.read_only).bind(actor.user.id)
        .bind(i32::from(bump_lock)).execute(db).await?;
    Ok(true)
}

async fn outcome(
    mut tx: Transaction<'static, Postgres>,
    actor: &Actor,
    id: Uuid,
    changed: bool,
    invalidate_access: bool,
) -> Result<Dataset, ApiError> {
    let output = record(&mut tx, actor, id, false).await?;
    if changed {
        notice(&mut tx, &output, invalidate_access).await?;
    }
    tx.commit().await?;
    Ok(output)
}

async fn notice(db: &mut PgConnection, row: &Dataset, invalidate: bool) -> Result<(), ApiError> {
    websocket::notify(db, "document.update", None, json!({
        "id":row.id,"node_kind":"document","owner_agent_id":row.owner_agent_id,
        "owner_user_id":row.owner_user_id,"revision":row.revision,"lock_version":row.lock_version
    })).await?;
    if invalidate {
        websocket::notify(db, "document.invalidate", None, json!({})).await?;
    }
    Ok(())
}

pub(crate) async fn delete(
    state: &AppState,
    actor: &Actor,
    headers: &HeaderMap,
    id: Uuid,
    version: i32,
) -> Result<(), ApiError> {
    validate_revision(version)?;
    let mut tx = transaction(state, actor, headers, true).await?;
    let row = record(&mut tx, actor, id, true).await?;
    if !row.can_manage {
        return Err(unavailable());
    }
    if row.deletion_protected {
        return Err(forbidden("A managed Document cannot be deleted"));
    }
    if row.lock_version != version {
        return Err(conflict("Dataset changed; reload before deleting"));
    }
    // Full descendant sharing reconciliation is not yet a native operation.
    // Refuse rather than leaving descendants accessible under inherited grants.
    let descendants = sqlx::query_scalar::<_, bool>(
        "SELECT EXISTS(SELECT FROM public.document_nesting WHERE parent_document_id=$1)",
    )
    .bind(id)
    .fetch_one(&mut *tx)
    .await?;
    if descendants {
        return Err(conflict(
            "A Dataset with child documents cannot yet be deleted by the native backend",
        ));
    }
    sqlx::query(
        "UPDATE public.documents SET deleted_at=clock_timestamp(),deleted_by=$2 WHERE id=$1",
    )
    .bind(id)
    .bind(actor.user.id)
    .execute(&mut *tx)
    .await?;
    sqlx::query("UPDATE public.document_revisions SET document_source_revision_id=NULL WHERE document_id=$1")
        .bind(id).execute(&mut *tx).await?;
    sqlx::query("DELETE FROM public.share_effective_access WHERE share_id=$1")
        .bind(row.share_id)
        .execute(&mut *tx)
        .await?;
    notice(&mut tx, &row, true).await?;
    tx.commit().await?;
    Ok(())
}

pub(crate) async fn history(
    state: &AppState,
    actor: &Actor,
    headers: &HeaderMap,
    id: Uuid,
    page: i64,
    size: i64,
) -> Result<Value, ApiError> {
    let offset = checked_page(page, size)?;
    let mut tx = transaction(state, actor, headers, false).await?;
    record(&mut tx, actor, id, false).await?;
    let history = revisions::list(&mut tx, id, offset, size).await?;
    tx.commit().await?;
    Ok(history)
}

fn checked_page(page: i64, size: i64) -> Result<i64, ApiError> {
    if page < 1 || !(1..=500).contains(&size) {
        return Err(invalid("Invalid Dataset pagination"));
    }
    (page - 1)
        .checked_mul(size)
        .ok_or_else(|| invalid("Invalid Dataset pagination"))
}

pub(crate) async fn revision(
    state: &AppState,
    actor: &Actor,
    headers: &HeaderMap,
    id: Uuid,
    number: i32,
) -> Result<Value, ApiError> {
    let mut tx = transaction(state, actor, headers, false).await?;
    record(&mut tx, actor, id, false).await?;
    let content = revisions::snapshot(&mut tx, id, number).await?;
    tx.commit().await?;
    Ok(json!({"revision":number,"content":content}))
}

pub(crate) async fn restore(
    state: &AppState,
    actor: &Actor,
    headers: &HeaderMap,
    id: Uuid,
    number: i32,
    expected: i32,
) -> Result<Dataset, ApiError> {
    validate_revision(expected)?;
    let mut tx = transaction(state, actor, headers, true).await?;
    let mut row = record(&mut tx, actor, id, true).await?;
    let content = revisions::snapshot(&mut tx, id, number).await?;
    check_write(&row, expected, None)?;
    let changed = replace(&mut tx, actor, &mut row, &content).await?;
    outcome(tx, actor, id, changed, false).await
}
