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

pub(super) mod applications;
mod codec;
mod library;
mod summary;
pub(super) use summary::refresh_pending;
pub(in crate::app::document) mod native_edit;
pub(crate) mod organization;
pub(super) mod revisions;
pub(crate) mod sharing_reads;
pub(crate) mod sharing_changes;
#[cfg(target_os = "linux")]
pub(crate) mod upload;

pub(crate) use library::{Library, list, query_bool};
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

pub(super) fn source_limit(value: Option<String>) -> usize {
    value
        .and_then(|value| value.parse::<usize>().ok())
        .filter(|value| *value >= 1024)
        .unwrap_or(MAX_SOURCE_DEFAULT)
}

pub(super) async fn validate_source(db: &mut PgConnection, source: &str) -> Result<String, ApiError> {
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

pub(super) fn validated_title(value: &str) -> Result<&str, ApiError> {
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
    let mut tx = scoped_transaction(state, actor, headers, codes, write).await?;
    if write && !actor.web_session {
        actor.lock_identity(&mut tx, headers).await?;
    }
    Ok(tx)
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
    let output = create_in(&mut tx, actor, &title, &content, owner_agent_id, None).await?;
    crate::core::events::Fact::DocumentCreated.commit(tx).await?;
    Ok(output)
}

/// A feature with its own creation privilege can save a private human Data
/// document and its reference atomically. The feature supplies a namespaced key.
pub(crate) async fn create_personal_source(
    tx: &mut Transaction<'_, Postgres>,
    actor: &Actor,
    title: &str,
    content: &str,
    creation_key: &str,
) -> Result<(Uuid, i32), ApiError> {
    let dataset = create_in(tx, actor, title, content, None, Some(creation_key)).await?;
    Ok((dataset.id, dataset.revision))
}

async fn create_in(
    tx: &mut Transaction<'_, Postgres>,
    actor: &Actor,
    title: &str,
    content: &str,
    owner_agent_id: Option<i32>,
    creation_key: Option<&str>,
) -> Result<Dataset, ApiError> {
    let title = validated_title(title)?;
    let normalized = validate_source(tx, content).await?;
    if let Some(owner) = owner_agent_id {
        if owner < 1 {
            return Err(invalid("Invalid Dataset owner"));
        }
        super::create::lock_managed_agent(tx, actor, owner).await.map_err(|error| {
            if error.status() == StatusCode::NOT_FOUND {
                forbidden("Agent not found in the current management scope.")
            } else {
                error
            }
        })?;
    }
    // Keep service.fingerprint's sorted compact JSON for legacy consumers.
    let fingerprint = json!({
        "content":content, "metadata":{}, "owner_agent":owner_agent_id,
        "owner_user":owner_agent_id.is_none().then_some(actor.user.id), "title":title
    }).to_string();
    let fingerprint = hex::encode(Sha256::digest(fingerprint));
    if let Some(key) = creation_key {
        // Same transaction lock as document.creation_keys.lock_creation_key.
        let lock = i64::from_be_bytes(Sha256::digest(key)[..8].try_into().expect("SHA256 prefix"));
        sqlx::query("SELECT pg_advisory_xact_lock($1)")
            .bind(lock)
            .execute(&mut **tx)
            .await?;
        let existing: Option<(Uuid, bool)> = sqlx::query_as(
            "SELECT id,coalesce(creation_fingerprint=$2 AND owner_user_id=$3 AND owner_agent_id IS NULL
                    AND document_format='data' AND deleted_at IS NULL,false)
             FROM public.documents WHERE creation_key=$1 FOR UPDATE",
        )
        .bind(key)
        .bind(&fingerprint)
        .bind(actor.user.id)
        .fetch_optional(&mut **tx)
        .await?;
        if let Some((id, same)) = existing {
            if !same {
                return Err(conflict("Dataset creation key already has another request"));
            }
            return record(tx, actor, id, false).await;
        }
    }
    let id = super::create::persist_data(tx, actor, owner_agent_id, title, content).await?;
    let min_chars = summary_min_chars(tx).await?;
    sqlx::query("UPDATE public.documents SET summary_pending=$2,creation_fingerprint=$3,creation_key=$4 WHERE id=$1")
        .bind(id)
        .bind(normalized.chars().count() > min_chars)
        .bind(fingerprint)
        .bind(creation_key)
        .execute(&mut **tx)
        .await?;
    record(tx, actor, id, false).await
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

/// Read a Data source under the caller's existing feature privileges and
/// transaction. A reference never bypasses the document's own live grants.
pub(crate) async fn source_content(
    tx: &mut Transaction<'_, Postgres>,
    actor: &Actor,
    id: Uuid,
    lock: bool,
) -> Result<String, ApiError> {
    Ok(record(tx, actor, id, lock).await?.content)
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

pub(super) async fn summary_min_chars(db: &mut PgConnection) -> Result<usize, ApiError> {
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
    let pending = summary::pending(tx, row, normalized).await?;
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

pub(super) async fn reserve_budget(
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
    levels: (Option<i32>, Option<i32>),
) -> Result<Dataset, ApiError> {
    validate_revision(version)?;
    let mut tx = transaction(state, actor, headers, true).await?;
    let existing = record(&mut tx, actor, id, true).await?;
    let sharing = levels != (None, None);
    if !(existing.can_write || existing.can_manage && !sharing && values.only_read_only()) {
        return Err(forbidden("Dataset is read only"));
    }
    if version != existing.lock_version || version == i32::MAX {
        return Err(conflict("Dataset changed; reload its metadata"));
    }
    if (sharing || values.read_only.is_some()) && !existing.can_manage {
        return Err(unavailable());
    }
    if sharing {
        sharing_changes::levels(&mut tx, &existing, levels).await?;
    }
    write_metadata(&mut tx, actor, &existing, values, false).await?;
    // A PATCH always advances the lock once, even with no supplied fields
    // or when the sharing projection already advanced it.
    super::sharing_level::advance_version(&mut tx, actor.user.id, id, version).await?;
    if sharing {
        return sharing_outcome(tx, actor, &existing).await;
    }
    outcome(tx, actor, id, true, true).await
}

// Python describes the previously authorized Dataset after committing the
// PATCH. An administrator may have just removed their own last grant. Never
// roll back that revocation or relax access checks on any subsequent read.
async fn sharing_outcome(
    mut tx: Transaction<'static, Postgres>,
    actor: &Actor,
    locked: &Dataset,
) -> Result<Dataset, ApiError> {
    let output = match record(&mut tx, actor, locked.id, false).await {
        Ok(updated) => updated,
        Err(error) if error.status() == StatusCode::NOT_FOUND => {
            sqlx::query_as(concat!(
                "WITH authorized_data AS (
                    SELECT d.id, s.global_access, s.group_access,
                           false AS can_write, false AS can_manage
                    FROM public.documents d JOIN public.share_configs s ON s.id=d.share_id
                    WHERE d.id=$1 AND s.id=$2 AND d.document_format='data'
                      AND d.deleted_at IS NULL AND s.deleted_at IS NULL
                ) ",
                include_str!("data_lifecycle/record.sql")
            ))
            .bind(locked.id)
            .bind(locked.share_id)
            .fetch_one(&mut *tx)
            .await?
        }
        Err(error) => return Err(error),
    };
    notice(&mut tx, &output, true).await?;
    tx.commit().await?;
    Ok(output)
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
    retire_data(&mut tx, id, row.share_id, actor.user.id).await?;
    notice(&mut tx, &row, true).await?;
    crate::core::events::Fact::DocumentDeleted.commit(tx).await?;
    Ok(())
}

/// Shared by the Dataset compatibility route and the Document library after
/// checking each route's own actor, management scope and write preconditions.
pub(super) async fn retire_data(
    db: &mut PgConnection,
    id: Uuid,
    share: Uuid,
    user: i32,
) -> Result<(), ApiError> {
    super::manager_projection::revoke_document(db, id, share).await?;
    sqlx::query(
        "UPDATE public.documents SET deleted_at=clock_timestamp(),deleted_by=$2 WHERE id=$1",
    )
    .bind(id)
    .bind(user)
    .execute(&mut *db)
    .await?;
    sqlx::query("UPDATE public.document_revisions SET document_source_revision_id=NULL WHERE document_id=$1")
        .bind(id).execute(&mut *db).await?;
    crate::app::memory::forget_resource_memories(db, &[format!("data://{id}")], true, user).await?;
    Ok(())
}

// Keep the live ACL and the related read in the same repeatable-read
// snapshot, without fetching or hashing the current document's JSON.
async fn authorized_read(
    state: &AppState,
    actor: &Actor,
    headers: &HeaderMap,
    id: Uuid,
) -> Result<Transaction<'static, Postgres>, ApiError> {
    let mut tx = transaction(state, actor, headers, false).await?;
    let (all_agents, admin) = access_scope(&mut tx, actor, false).await?;
    sqlx::query(concat!(
        include_str!("access.sql"),
        include_str!("data_lifecycle/authorized.sql"),
        "SELECT id FROM authorized_data"
    ))
    .bind(id)
    .bind(actor.user.id)
    .bind(None::<i32>)
    .bind(false)
    .bind(all_agents)
    .bind(true)
    .bind(admin)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or_else(unavailable)?;
    Ok(tx)
}

pub(crate) async fn attachments(
    state: &AppState,
    actor: &Actor,
    headers: &HeaderMap,
    id: Uuid,
) -> Result<Vec<Value>, ApiError> {
    let mut tx = transaction(state, actor, headers, false).await?;
    let (all_agents, admin) = access_scope(&mut tx, actor, false).await?;
    // The attachment retains its receiving Service URI. The file registry
    // supplies the current display name, never a new right to read its bytes.
    let rows: Option<Value> = sqlx::query_scalar(concat!(
        include_str!("access.sql"),
        include_str!("data_lifecycle/authorized.sql"),
        "SELECT coalesce((SELECT jsonb_agg(jsonb_build_object(
            'id', a.id, 'uri', a.uri, 'name', COALESCE(f.name, a.name),
            'media_type', a.media_type, 'size_bytes', a.size_bytes, 'sha256', a.sha256) ORDER BY a.created_at,a.id)
         FROM public.dataset_attachments a
         LEFT JOIN public.files f ON f.id=a.file_id AND f.deleted_at IS NULL
         WHERE a.dataset_id=$1 AND a.deleted_at IS NULL AND (a.file_id IS NULL OR EXISTS(
             SELECT FROM public.file_context_access r JOIN permissions p
             ON p.agent_id=r.agent_id OR (p.agent_id IS NULL AND r.user_id=$2)
             WHERE r.file_id=a.file_id AND r.in_document AND p.level>0
         ))), '[]'::jsonb) FROM authorized_data"
    ))
    .bind(id).bind(actor.user.id).bind(None::<i32>).bind(false)
    .bind(all_agents).bind(true).bind(admin)
    .fetch_optional(&mut *tx)
    .await?;
    tx.commit().await?;
    serde_json::from_value(rows.ok_or_else(unavailable)?).map_err(|_| ApiError::internal())
}

pub(crate) async fn rename_attachment(
    state: &AppState,
    actor: &Actor,
    headers: &HeaderMap,
    id: Uuid,
    attachment: Uuid,
    name: &str,
) -> Result<(), ApiError> {
    let name = crate::core::storage::display_name(name)
        .ok_or_else(|| invalid("Invalid file name"))?;
    let mut tx = transaction(state, actor, headers, true).await?;
    if !record(&mut tx, actor, id, true).await?.can_write {
        return Err(unavailable());
    }
    let file = sqlx::query_scalar::<_, Option<Uuid>>(
        "SELECT file_id FROM public.dataset_attachments
         WHERE dataset_id=$1 AND id=$2 AND deleted_at IS NULL FOR UPDATE",
    )
    .bind(id)
    .bind(attachment)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, "Dataset attachment not found"))?
    .ok_or_else(|| invalid("Only registered internal files can be renamed"))?;
    sqlx::query(
        "UPDATE public.files SET name=$2,
            updated_at=CASE WHEN name<>$2 THEN clock_timestamp() ELSE updated_at END,
            updated_by=CASE WHEN name<>$2 THEN $3 ELSE updated_by END
         WHERE id=$1 AND deleted_at IS NULL RETURNING id",
    )
    .bind(file)
    .bind(name)
    .bind(actor.user.id)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, file.to_string()))?;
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
    let mut tx = authorized_read(state, actor, headers, id).await?;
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
    let mut tx = authorized_read(state, actor, headers, id).await?;
    let content = revisions::read(&mut tx, id, number).await?;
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
    let content = revisions::read(&mut tx, id, number).await?.unwrap_or_default();
    check_write(&row, expected, None)?;
    let changed = replace(&mut tx, actor, &mut row, &content).await?;
    outcome(tx, actor, id, changed, false).await
}
