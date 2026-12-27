//! The common Document editor, not the Dataset compatibility UI.

use std::collections::HashSet;

use axum::{
    Json, Router,
    body::to_bytes,
    extract::{Path, Query, Request, State, rejection::JsonRejection},
    http::{HeaderMap, StatusCode},
    routing::{patch, post},
};
use base64::{Engine, engine::general_purpose::STANDARD};
use caseless::Caseless;
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use sqlx::{PgConnection, Postgres, Transaction, types::Json as DbJson};
use uuid::Uuid;

use crate::core::{
    authorize,
    editorial::safe_text,
    http::{ApiError, AppState},
    user::Actor,
};

use super::{
    Author, Dataset, Metadata, conflict, forbidden, invalid, replace_with_author, request_limit,
    scoped_transaction, unavailable, validated_title, write_metadata,
};

mod properties;
use super::super::summary_http::manual::{Temporal, present};
use chrono::{DateTime, Utc};

const EDIT: &[&str] = &["DOCUMENT_EDIT", "DOCUMENT_ADMIN"];

pub(in crate::app::document) fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/documents/{document_id}", patch(save))
        .route(
            "/api/documents/{document_id}/content-revisions/{revision}/restore",
            post(restore),
        )
}

#[derive(Deserialize)]
struct Context {
    actor_agent_id: Option<i32>,
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub(in crate::app::document) struct Edit {
    #[serde(default, deserialize_with = "present")]
    pub(in crate::app::document) filename: Option<Option<String>>,
    pub(in crate::app::document) metadata: Option<serde_json::Map<String, Value>>,
    #[serde(default, deserialize_with = "present")]
    pub(in crate::app::document) valid_from: Option<Option<DateTime<Utc>>>,
    #[serde(default, deserialize_with = "present")]
    pub(in crate::app::document) valid_until: Option<Option<DateTime<Utc>>>,
    #[serde(default, deserialize_with = "present")]
    pub(in crate::app::document) temporal: Option<Option<Temporal>>,
    pub(in crate::app::document) visibility: Option<String>,
    pub(in crate::app::document) read_only: Option<bool>,
    #[serde(skip)]
    pub(in crate::app::document) properties_changed: bool,
    pub(in crate::app::document) expected_revision: Option<i32>,
    pub(in crate::app::document) expected_lock_version: Option<i32>,
    pub(in crate::app::document) title: Option<String>,
    pub(in crate::app::document) keywords: Option<Vec<String>>,
    pub(in crate::app::document) payload: Option<Payload>,
    pub(in crate::app::document) content_type: Option<String>,
    pub(in crate::app::document) media_type: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Restore {
    expected_revision: i32,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(in crate::app::document) struct Payload {
    text: Option<String>,
    base64: Option<String>,
}

impl Payload {
    pub(in crate::app::document) fn into_source(self, format: &str) -> Result<String, ApiError> {
        let invalid_payload = || {
            invalid(format!(
                "Provide exactly one UTF-8 text or base64 {format} payload."
            ))
        };
        match (self.text, self.base64) {
            (Some(source), None) => Ok(source),
            (None, Some(source)) => {
                let bytes = STANDARD.decode(source).map_err(|_| invalid_payload())?;
                String::from_utf8(bytes).map_err(|_| invalid_payload())
            }
            _ => Err(invalid_payload()),
        }
    }
}

async fn save(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    Query(context): Query<Context>,
    request: Request,
) -> Result<Json<Value>, ApiError> {
    authorize::require_any(&state.pool, &actor, &headers, EDIT).await?;
    if context.actor_agent_id.is_some_and(|id| id < 1) {
        return Err(invalid("Invalid acting Agent identity."));
    }
    let quota = request_limit(&state.pool).await?;
    let raw = to_bytes(request.into_body(), quota)
        .await
        .map_err(|_| invalid("Document request exceeds its byte limit."))?;
    let mut edit: Edit =
        serde_json::from_slice(&raw).map_err(|_| invalid("Invalid document edit."))?;
    drop(raw);
    if edit.payload.is_some()
        && headers
            .get("x-editorial-profile-version")
            .and_then(|value| value.to_str().ok())
            != Some("1")
    {
        return Err(conflict(
            "Editorial HTML profile 1 is required. Reload the application and preserve your draft before retrying.",
        ));
    }
    if [edit.expected_revision, edit.expected_lock_version]
        .into_iter()
        .flatten()
        .any(|version| version < 1)
    {
        return Err(invalid("Invalid document revision or lock version."));
    }
    let selected = context.actor_agent_id;
    let text = super::super::text_edit::prepare(&state, &actor, id, selected, &mut edit).await?;
    let mut tx = scoped_transaction(&state, &actor, &headers, EDIT, true).await?;
    let global = if let Some(agent) = selected {
        super::super::create::lock_managed_agent(&mut tx, &actor, agent).await?
    } else {
        false
    };
    let editor = Editor {
        user: actor.user.id,
        selected,
        global,
    };
    edit.properties_changed = edit.write_properties(&mut tx, &editor, id).await?;
    if let Some(text) = text {
        let properties_changed = edit.properties_changed;
        let changed = super::super::text_edit::publish(&mut tx, &actor, &editor, id, edit, text).await?;
        let output = editor.public(&mut tx, id).await?;
        use crate::core::events::Fact;
        let mut facts = Vec::new();
        if changed {
            facts.push(Fact::DocumentContentRevised);
        }
        if properties_changed {
            facts.push(Fact::DocumentMetadataChanged);
        }
        crate::core::events::commit(tx, facts).await?;
        if changed {
            super::super::after_document_updates(&state.pool, &[id], actor.user.id).await;
        }
        return Ok(Json(output));
    }
    let head = super::super::managed_write::lock_head(&mut tx, id).await?.ok_or_else(unavailable)?;
    if head.document_format.contains('.') {
        let current = editor.public(&mut tx, id).await?;
        if current["access"]["can_write"] != true {
            return Err(forbidden("Document write access denied."));
        }
        if edit.expected_revision.is_some_and(|version| version != head.revision)
            || edit.payload.is_some() && edit.expected_revision.is_none()
            || edit.expected_lock_version.is_some_and(|version| version != head.lock_version)
        {
            return Err(conflict("The document changed while it was being edited."));
        }
        if !matches!(edit.media_type.as_deref(), None | Some("image/png"))
            || !matches!(edit.content_type.as_deref(), None | Some("binary"))
        {
            return Err(invalid("Expected a binary PNG edit."));
        }
        use crate::core::events::Fact;
        let title = edit
            .title
            .as_deref()
            .map(super::super::text_edit::title)
            .transpose()?
            .filter(|value| current["title"] != *value);
        let keywords = edit
            .keywords
            .map(normalize_keywords)
            .transpose()?
            .map(|values| json!(values))
            .filter(|values| current["keywords"] != *values);
        let mut facts = Vec::new();
        if (title.is_some() || keywords.is_some()) && current["deletion_protected"] == true {
            return Err(forbidden("Protected document metadata."));
        }
        if title.is_some() || keywords.is_some() || edit.properties_changed {
            if edit.expected_lock_version.is_none() {
                return Err(conflict(
                    "Reload the document and supply expected_lock_version to change its metadata.",
                ));
            }
            // A binary revision increments the lock version itself and seals the new title.
            sqlx::query(
                "UPDATE public.documents SET title=coalesce($2,title),
                keywords=coalesce($3,keywords),updated_at=now(),updated_by=$4,
                lock_version=lock_version+$5 WHERE id=$1",
            )
            .bind(id)
            .bind(title)
            .bind(&keywords)
            .bind(editor.user)
            .bind(i32::from(edit.payload.is_none()))
            .execute(&mut *tx)
            .await?;
            facts.extend([Fact::DocumentUpdated, Fact::DocumentMetadataChanged]);
            if title.is_some() {
                facts.push(Fact::DocumentRenamed);
            }
            if keywords.is_some() {
                facts.push(Fact::DocumentKeywordsChanged);
            }
        }
        if edit.payload.is_none() {
            return finish(&state, tx, &editor, id, facts).await;
        }
        let Some(Payload { base64: Some(data), text: None }) = edit.payload else {
            return Err(invalid("Expected base64 document content."));
        };
        let bytes = STANDARD.decode(data).map_err(|_| invalid("Invalid base64 document."))?;
        let upload = super::super::plugin_content::revise(
            &mut tx, id, editor.user, editor.selected, &head.document_format, bytes,
        ).await?;
        let output = editor.public(&mut tx, id).await?;
        facts.push(Fact::DocumentContentRevised);
        upload.commit_with_facts(tx, facts).await?;
        super::super::after_document_updates(&state.pool, &[id], actor.user.id).await;
        return Ok(Json(output));
    }
    let format_version = head.native_data_version.ok_or_else(unavailable)?;
    let mut row = editor.record(&mut tx, id).await?;
    if !row.can_write {
        return Err(forbidden("Document write access denied."));
    }
    if edit
        .expected_revision
        .is_some_and(|version| version != row.revision)
        || edit
            .expected_lock_version
            .is_some_and(|version| version != row.lock_version)
    {
        return Err(conflict(
            "The document changed while it was being edited; reload and retry.",
        ));
    }
    if !matches!(edit.media_type.as_deref(), None | Some("application/json"))
        || !matches!(edit.content_type.as_deref(), None | Some("text"))
    {
        return Err(conflict("A Data document remains JSON."));
    }
    let title = edit.title.as_deref().map(validated_title).transpose()?;
    if title.is_some_and(|value| !safe_text(value)) {
        return Err(invalid(
            "The document title contains unsupported sensitive text.",
        ));
    }
    if row.deletion_protected && title.is_some_and(|value| value != row.title) {
        return Err(forbidden(
            "The title of a protected document cannot be changed.",
        ));
    }
    let keywords = edit.keywords.map(normalize_keywords).transpose()?;
    let metadata = Metadata {
        title: title.filter(|value| *value != row.title).map(str::to_owned),
        keywords: keywords.filter(|values| json!(values) != row.keywords),
        ..Metadata::default()
    };
    let saved = if let Some(payload) = edit.payload {
        if edit.expected_revision.is_none() || format_version != 1 {
            return Err(conflict(
                "Read the current Data document revision with a compatible editor before writing.",
            ));
        }
        let source = payload.into_source("Data")?;
        if !safe_text(&source) {
            return Err(invalid(
                "The document source contains unsupported sensitive text.",
            ));
        }
        // The existing Document HTTP contract attributes editor revisions to
        // the human acting directly, not the manager acting as an Agent.
        replace_with_author(&mut tx, &actor, &mut row, &source, Author::Document(editor.author_user())).await?
    } else {
        false
    };
    use crate::core::events::Fact;
    let renamed = metadata.title.is_some();
    let keywords = metadata.keywords.is_some();
    let edited = write_metadata(&mut tx, &actor, &row, metadata, !saved).await?;
    if edit.properties_changed && !saved && !edited {
        sqlx::query(
            "UPDATE public.documents SET updated_at=now(),updated_by=$2,
              lock_version=lock_version+1 WHERE id=$1",
        )
        .bind(id)
        .bind(editor.user)
        .execute(&mut *tx)
        .await?;
    }
    let edited = edited || edit.properties_changed;
    let mut facts = Vec::new();
    if saved || edited {
        facts.push(Fact::DocumentUpdated);
    }
    if saved {
        facts.push(Fact::DocumentContentRevised);
    }
    if edited {
        facts.push(Fact::DocumentMetadataChanged);
        if renamed { facts.push(Fact::DocumentRenamed); }
        if keywords { facts.push(Fact::DocumentKeywordsChanged); }
    }
    finish(&state, tx, &editor, id, facts).await
}

async fn restore(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path((id, revision)): Path<(Uuid, i32)>,
    body: Result<Json<Restore>, JsonRejection>,
) -> Result<Json<Value>, ApiError> {
    let mut tx = scoped_transaction(&state, &actor, &headers, EDIT, true).await?;
    let Json(input) = body.map_err(|_| invalid("Invalid Data document restoration."))?;
    if input.expected_revision < 1 || revision < 1 {
        return Err(invalid("Invalid document revision."));
    }
    let head = super::super::managed_write::lock_head(&mut tx, id).await?
        .ok_or_else(unavailable)?;
    if head.document_format == "text" {
        let editor = Editor::for_restore(&mut tx, &actor, id).await?;
        let source = editor.sealed_revision(&mut tx, id, revision).await?
            .into_source(1, "text/html")?;
        tx.commit().await?;
        return restore_text(&state, &actor, &headers, id, revision,
            input.expected_revision, editor, source).await;
    }
    if head.document_format.contains('.') {
        let editor = Editor::for_restore(&mut tx, &actor, id).await?;
        if head.revision != input.expected_revision {
            return Err(conflict("The document changed while restoring."));
        }
        let source = editor.sealed_revision(&mut tx, id, revision).await?;
        let file = source.file_id.ok_or_else(unavailable)?;
        let metadata = source.metadata.ok_or_else(unavailable)?.0;
        let current = editor.public(&mut tx, id).await?;
        if current["format_version"] != metadata.format_version
            || source.content_type.as_deref() != Some("binary")
            || source.media_type.as_deref() != Some("image/png")
            || source.content.is_some()
        {
            return Err(conflict("Incompatible historical document."));
        }
        let bytes = super::super::source::read_content(
            &mut tx, source.provider_code.as_deref(), source.resource_id.as_deref(), None, Some(file),
        ).await?;
        if hex::encode(Sha256::digest(&bytes)) != metadata.content_hash {
            return Err(conflict("Historical document hash mismatch."));
        }
        let upload = super::super::plugin_content::revise(
            &mut tx, id, editor.user, editor.selected, &head.document_format, bytes,
        ).await?;
        let output = editor.public(&mut tx, id).await?;
        upload.commit(tx, crate::core::events::Fact::DocumentRevisionRestored).await?;
        super::super::after_document_updates(&state.pool, &[id], actor.user.id).await;
        return Ok(Json(output));
    }
    let format_version = head.native_data_version.ok_or_else(unavailable)?;
    let editor = Editor::for_restore(&mut tx, &actor, id).await?;
    let mut row = editor.record(&mut tx, id).await?;
    if row.revision != input.expected_revision {
        return Err(conflict(
            "The document changed while its revision was being restored; reload and retry.",
        ));
    }
    let version = editor.sealed_revision(&mut tx, id, revision).await?;
    let source = version.into_source(format_version, "application/json")?;
    let changed = if source == row.content {
        false
    } else {
        if !safe_text(&source) {
            return Err(invalid(
                "The historical source contains unsupported sensitive text.",
            ));
        }
        replace_with_author(&mut tx, &actor, &mut row, &source, Author::Document(editor.author_user())).await?
    };
    let facts = if changed { vec![crate::core::events::Fact::DocumentRevisionRestored] } else { vec![] };
    finish(&state, tx, &editor, id, facts).await
}

// Parse a sealed version outside the sharing lock, exactly as for autosave.
// Publication must still see the same selected writer and immutable source.
async fn restore_text(
    state: &AppState,
    actor: &Actor,
    headers: &HeaderMap,
    id: Uuid,
    revision: i32,
    expected: i32,
    initial: Editor,
    mut source: String,
) -> Result<Json<Value>, ApiError> {
    let digest = Sha256::digest(source.as_bytes());
    if source.starts_with(r#"<pre data-html-page="true"><code class="language-html">"#) {
        source = source.replacen(r#" data-html-page="true""#, "", 1);
    }
    let mut edit = Edit {
        expected_revision: Some(expected),
        expected_lock_version: None,
        payload: Some(Payload { text: Some(source), base64: None }),
        content_type: None,
        media_type: None,
        title: None,
        keywords: None,
        ..Edit::default()
    };
    let prepared = super::super::text_edit::prepare(state, actor, id, initial.selected, &mut edit)
        .await?.ok_or_else(unavailable)?;
    let mut tx = scoped_transaction(state, actor, headers, EDIT, true).await?;
    let editor = Editor::for_restore(&mut tx, actor, id).await?;
    if editor.selected != initial.selected {
        return Err(unavailable());
    }
    let source = editor.sealed_revision(&mut tx, id, revision).await?
        .into_source(1, "text/html")?;
    if Sha256::digest(source.as_bytes()) != digest {
        return Err(conflict("The historical source changed during restoration."));
    }
    drop(source);
    let changed = super::super::text_edit::publish(&mut tx, actor, &editor, id, edit, prepared).await?;
    let output = editor.public(&mut tx, id).await?;
    crate::core::events::Fact::DocumentRevisionRestored.commit_if(tx, changed).await?;
    if changed {
        super::super::after_document_updates(&state.pool, &[id], actor.user.id).await;
    }
    Ok(Json(output))
}

async fn finish(
    state: &AppState,
    mut tx: Transaction<'static, Postgres>,
    editor: &Editor,
    id: Uuid,
    facts: Vec<crate::core::events::Fact>,
) -> Result<Json<Value>, ApiError> {
    let changed = !facts.is_empty();
    let output = editor.public(&mut tx, id).await?;
    if changed {
        super::super::realtime::publish_public(&mut tx, &output).await?;
    }
    crate::core::events::commit(tx, facts).await?;
    if changed {
        super::super::after_document_updates(&state.pool, &[id], editor.user).await;
    }
    Ok(Json(output))
}

#[cfg(test)]
mod tests;

pub(in crate::app::document) fn normalize_keywords(
    values: Vec<String>,
) -> Result<Vec<String>, ApiError> {
    if values.len() > 50
        || values
            .iter()
            .any(|keyword| keyword.contains('\0') || !safe_text(keyword))
    {
        return Err(invalid("Invalid document keywords."));
    }
    let mut seen = HashSet::new();
    Ok(values
        .into_iter()
        .filter_map(|raw| {
            let keyword: String = raw.trim().chars().take(100).collect();
            (!keyword.is_empty()
                && seen.insert(keyword.chars().default_case_fold().collect::<String>()))
            .then_some(keyword)
        })
        .collect())
}

pub(in crate::app::document) struct Editor {
    pub(in crate::app::document) user: i32,
    pub(in crate::app::document) selected: Option<i32>,
    pub(in crate::app::document) global: bool,
}

impl Editor {
    // The historical endpoint does not take an Agent selector. Like Python,
    // prefer the human if they can write, then the first writable managed Agent.
    async fn for_restore(
        tx: &mut Transaction<'_, Postgres>,
        actor: &Actor,
        id: Uuid,
    ) -> Result<Self, ApiError> {
        let writer = super::super::managed_write::find(tx, actor, id, false)
            .await?
            .ok_or_else(unavailable)?;
        Ok(Self {
            user: writer.user,
            selected: writer.agent,
            global: writer.global,
        })
    }

    fn author_user(&self) -> Option<i32> {
        self.selected.is_none().then_some(self.user)
    }

    async fn record(&self, db: &mut PgConnection, id: Uuid) -> Result<Dataset, ApiError> {
        // Unlike the Dataset compatibility list, this endpoint never borrows
        // access from another managed Agent when the actor did not select one.
        super::access::Access::exact(self.user, self.selected, self.global)
            .record(db, id)
            .await?
            .ok_or_else(|| forbidden("Document write access denied."))
    }

    async fn public(&self, db: &mut PgConnection, id: Uuid) -> Result<Value, ApiError> {
        super::super::managed_write::public(db, id, self.user, self.selected, self.global, false)
            .await
    }

    async fn sealed_revision(
        &self,
        db: &mut PgConnection,
        id: Uuid,
        revision: i32,
    ) -> Result<SealedRevision, ApiError> {
        // Use the canonical historical read predicate. It accepts a sealed
        // legacy Work version, but never a draft or an unsealed autosave.
        sqlx::query_as::<_, SealedRevision>(concat!(
            include_str!("../access.sql"),
            include_str!("../history-detail.sql"),
        ))
        .bind(id)
        .bind(self.user)
        .bind(self.selected)
        .bind(false)
        .bind(self.global)
        .bind(false)
        .bind(revision)
        .fetch_optional(db)
        .await?
        .filter(|row| row.metadata.is_some())
        .ok_or_else(|| {
            ApiError::new(
                StatusCode::NOT_FOUND,
                "Document content revision not found.",
            )
        })
    }
}

#[derive(Deserialize)]
struct SealedMetadata {
    format_version: i32,
    content_hash: String,
}

#[derive(sqlx::FromRow)]
struct SealedRevision {
    metadata: Option<DbJson<SealedMetadata>>,
    provider_code: Option<String>,
    resource_id: Option<String>,
    content_type: Option<String>,
    media_type: Option<String>,
    file_id: Option<Uuid>,
    content: Option<String>,
}

impl SealedRevision {
    fn into_source(self, current_format: i32, media_type: &str) -> Result<String, ApiError> {
        let incompatible = || conflict("This historical version is not a compatible document source.");
        let Some(DbJson(metadata)) = self.metadata else {
            return Err(incompatible());
        };
        if current_format != 1
            || metadata.format_version != current_format
            || self.provider_code.as_deref() != Some("native")
            || self.content_type.as_deref() != Some("text")
            || self.media_type.as_deref() != Some(media_type)
            || self.file_id.is_some()
        {
            return Err(incompatible());
        }
        let source = self.content.ok_or_else(incompatible)?;
        if hex::encode(Sha256::digest(source.as_bytes())) != metadata.content_hash {
            return Err(conflict(
                "The historical source no longer matches its content hash.",
            ));
        }
        Ok(source)
    }
}
