//! Native Text autosave. Preparation uses the canonical HTML codec without a
//! database lock. Publication rechecks the exact actor, draft and manifests.

use std::collections::BTreeSet;

use axum::http::StatusCode;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use sqlx::{FromRow, PgConnection};
use uuid::Uuid;

use crate::core::{
    authorize,
    editorial::fragment::{Profile, normalize_fragment, parse_fragment},
    util::safe_text,
    http::{ApiError, AppState},
    params::{stored_value, stored_value_in},
    user::Actor,
    websocket,
};

use super::data_lifecycle::{
    native_edit::{Edit, Editor},
    revisions,
};

pub(super) mod applications;
mod attachments;
#[cfg(test)]
#[path = "tests/text_edit/mod.rs"]
mod tests;

const QUOTA_DEFAULT: usize = 100_000_000;
const CONFLICT: &str = "The document changed while it was being edited; reload and retry.";
const GOAL_TITLE: &str = "The title, owner, and Goal association of a tracking document are controlled by its Goal and cannot be changed directly.";

#[derive(FromRow)]
struct Snapshot {
    revision: i32,
    lock_version: i32,
    can_write: bool,
    format_version: i32,
    content_profile_version: Option<i32>,
    media_type: String,
    provider_code: String,
    storage_kind: String,
    content_type: String,
    deletion_protected: bool,
    goal_managed: bool,
}

impl Snapshot {
    fn verify(&self, edit: &Edit, writing_content: bool) -> Result<(), ApiError> {
        if !self.can_write {
            return Err(error(
                StatusCode::FORBIDDEN,
                "Document write access denied.",
            ));
        }
        if edit
            .expected_revision
            .is_some_and(|version| version != self.revision)
            || edit
                .expected_lock_version
                .is_some_and(|version| version != self.lock_version)
        {
            return Err(error(StatusCode::CONFLICT, CONFLICT));
        }
        if writing_content && (self.provider_code != "native"
            || self.storage_kind != "text"
            || self.content_type != "text"
            || self.media_type != "text/html"
            || self.format_version != 1
            || self.content_profile_version != Some(1))
        {
            return Err(error(
                StatusCode::CONFLICT,
                "This document format version requires a compatible editor",
            ));
        }
        if edit
            .content_type
            .as_deref()
            .is_some_and(|kind| kind != self.content_type)
            || edit
                .media_type
                .as_deref()
                .is_some_and(|media| media != self.media_type)
        {
            return Err(error(
                StatusCode::CONFLICT,
                "Editorial content must retain its text/html profile.",
            ));
        }
        Ok(())
    }

    fn profile(&self) -> Profile {
        if self.deletion_protected {
            Profile::RichText
        } else {
            Profile::Document
        }
    }
}

const POLICY: &str = concat!(
    include_str!("access.sql"),
    "SELECT a.can_write,d.revision,d.lock_version,d.format_version,d.content_profile_version,
            d.media_type,d.provider_code,d.storage_kind,d.content_type,d.deletion_protected,
            COALESCE(d.metadata->>'goal_document_kind' IN ('description','tracking'),false) AS goal_managed
     FROM access a JOIN public.documents d ON d.id=a.id WHERE a.document_format='text'"
);

pub(super) struct Prepared {
    protected: bool,
    goal_managed: bool,
    content: Option<PreparedContent>,
}

struct PreparedContent {
    html: String,
    digest: String,
    search_text: String,
    images: BTreeSet<String>,
}

pub(super) async fn prepare(
    state: &AppState,
    actor: &Actor,
    document: Uuid,
    selected: Option<i32>,
    edit: &mut Edit,
) -> Result<Option<Prepared>, ApiError> {
    let mut db = state.pool.acquire().await?;
    let global = selected.is_some()
        && authorize::check_any_in(&mut *db, actor, &["AGENT_MANAGE_ALL"]).await?;
    let snapshot = snapshot(&mut db, document, actor.user.id, selected, global).await?;
    let Some(snapshot) = snapshot else {
        return Ok(None);
    };
    if let Some(agent) = selected {
        super::source::require_agent(&mut db, actor, agent, global).await?;
    }
    drop(db);
    snapshot.verify(edit, edit.payload.is_some())?;
    let protected = snapshot.deletion_protected;
    let goal_managed = snapshot.goal_managed;
    let profile = snapshot.profile();
    let content = if let Some(payload) = edit.payload.take() {
        let quota = source_limit(stored_value(&state.pool, "MEMORY_RESOURCE_MAX_BYTES").await?);
        let source = payload.into_source("Text")?;
        Some(
            tokio::task::spawn_blocking(move || {
                prepare_content(source, quota, profile)
            })
            .await
            .map_err(|_| ApiError::internal())??,
        )
    } else {
        None
    };
    Ok(Some(Prepared {
        protected,
        goal_managed,
        content,
    }))
}

/// Work has no existing attachment manifest to authorize embedded images.
pub(super) async fn prepare_creation(
    db: &mut PgConnection,
    source: String,
) -> Result<(String, String), ApiError> {
    let quota = source_limit(stored_value_in(db, "MEMORY_RESOURCE_MAX_BYTES").await?);
    let parsed = prepare_content(source, quota, Profile::Document)?;
    if !parsed.images.is_empty() {
        return Err(invalid("Create the Document before attaching images."));
    }
    Ok((parsed.html, parsed.search_text))
}

pub(super) fn mindmap_body(
    source: String,
    quota: usize,
    existing: Option<(Uuid, &Value)>,
) -> Result<String, ApiError> {
    let parsed = prepare_content(source, quota, Profile::Document)?;
    if !parsed.images.is_empty() {
        let (id, metadata) = existing.ok_or_else(|| invalid(attachments::FORBIDDEN))?;
        attachments::reconcile(id, metadata, &parsed.images).map_err(invalid)?;
    }
    Ok(parsed.html)
}

fn prepare_content(
    source: String,
    quota: usize,
    profile: Profile,
) -> Result<PreparedContent, ApiError> {
    check_size(&source, quota)?;
    let html = normalize_fragment(&source, profile).map_err(invalid)?;
    check_size(&html, quota)?;
    if !safe_text(&html) || html.contains('\0') {
        return Err(invalid(
            "The document source contains unsupported sensitive text.",
        ));
    }
    let fragment = parse_fragment(&html, profile).map_err(invalid)?;
    applications::validate(&fragment, profile == Profile::RichText).map_err(invalid)?;
    let search_text = fragment.visible_text().map_err(invalid)?;
    let images = fragment.image_references().map_err(invalid)?;
    let digest = hex::encode(Sha256::digest(html.as_bytes()));
    Ok(PreparedContent {
        html,
        digest,
        search_text,
        images,
    })
}

#[derive(FromRow)]
struct Head {
    owner_agent_id: Option<i32>,
    owner_user_id: Option<i32>,
    title: String,
    keywords: Value,
    metadata: Value,
    content_hash: String,
    summary_content: Option<String>,
    summary_source_text: Option<String>,
    summary_generated: bool,
    summary_media_type: String,
}

pub(super) async fn publish(
    db: &mut PgConnection,
    actor: &Actor,
    editor: &Editor,
    document: Uuid,
    edit: Edit,
    prepared: Prepared,
) -> Result<bool, ApiError> {
    if actor.user.id != editor.user {
        return Err(error(
            StatusCode::FORBIDDEN,
            "Document write access denied.",
        ));
    }
    publish_editor(db, editor, document, edit, prepared, Publication::Http).await
}

/// Goal supplies the locked, authorized owner. Match the exact tracking
/// document and Goal before permitting a managed title change.
pub(crate) async fn update_goal_tracking_as(
    db: &mut PgConnection,
    manager: i32,
    global: bool,
    agent: i32,
    goal: Uuid,
    document: Uuid,
    title: Option<&str>,
    source: Option<&str>,
) -> Result<(), ApiError> {
    write_goal_tracking(
        db,
        manager,
        global,
        agent,
        goal,
        document,
        title,
        source,
        Publication::Goal,
    )
    .await
}

/// Keep the same owner and document checks for automatic label repairs,
/// without attributing the operation to the agent's human manager.
pub(crate) async fn rename_goal_tracking_system(
    db: &mut PgConnection,
    manager: i32,
    agent: i32,
    goal: Uuid,
    document: Uuid,
    title: &str,
) -> Result<(), ApiError> {
    write_goal_tracking(
        db,
        manager,
        false,
        agent,
        goal,
        document,
        Some(title),
        None,
        Publication::SystemTitle,
    )
    .await
}

async fn write_goal_tracking(
    db: &mut PgConnection,
    manager: i32,
    global: bool,
    agent: i32,
    goal: Uuid,
    document: Uuid,
    title: Option<&str>,
    source: Option<&str>,
    publication: Publication,
) -> Result<(), ApiError> {
    let tracking = super::load_goal_tracking_for_judgement(db, goal, agent, document)
        .await?
        .ok_or_else(|| error(StatusCode::CONFLICT, CONFLICT))?;
    let content = if let Some(source) = source {
        let quota = source_limit(stored_value_in(&mut *db, "MEMORY_RESOURCE_MAX_BYTES").await?);
        Some(prepare_content(
            source.to_owned(),
            quota,
            Profile::RichText,
        )?)
    } else {
        None
    };
    let edit = Edit {
        expected_revision: Some(tracking.revision),
        expected_lock_version: Some(tracking.lock_version),
        title: title.map(|s| format!("{s} — Suivi")),
        keywords: None,
        payload: None,
        content_type: None,
        media_type: None,
        ..Edit::default()
    };
    let editor = Editor {
        user: manager,
        selected: Some(agent),
        global,
    };
    publish_editor(
        db,
        &editor,
        document,
        edit,
        Prepared {
            protected: true,
            goal_managed: true,
            content,
        },
        publication,
    )
    .await?;
    Ok(())
}

enum Publication {
    Http,
    Goal,
    SystemTitle,
    Tool {
        agent: i32,
        work: Option<Uuid>,
        append: bool,
    },
}

/// Reuse the editorial validator and manifest reconciliation under the
/// same document lock as the single-action authorization.
pub(super) async fn publish_tool(
    db: &mut PgConnection,
    editor: &Editor,
    document: Uuid,
    edit: Edit,
    source: Option<String>,
    work: Option<Uuid>,
    append: bool,
) -> Result<(), ApiError> {
    let agent = editor.selected.ok_or_else(|| invalid("Missing agent"))?;
    let policy = snapshot(db, document, editor.user, editor.selected, editor.global)
        .await?
        .ok_or_else(|| error(StatusCode::NOT_FOUND, "Document not found."))?;
    let content = if let Some(source) = source {
        let quota = source_limit(stored_value_in(&mut *db, "MEMORY_RESOURCE_MAX_BYTES").await?);
        Some(prepare_content(source, quota, policy.profile())?)
    } else {
        None
    };
    let prepared = Prepared {
        protected: policy.deletion_protected,
        goal_managed: policy.goal_managed,
        content,
    };
    if publish_editor(
        db,
        editor,
        document,
        edit,
        prepared,
        Publication::Tool {
            agent,
            work,
            append,
        },
    )
    .await?
    {
        crate::app::document::memory_port::stage_document_structure(db, &[document], &[]).await?;
    }
    Ok(())
}

async fn publish_editor(
    db: &mut PgConnection,
    editor: &Editor,
    document: Uuid,
    edit: Edit,
    prepared: Prepared,
    publication: Publication,
) -> Result<bool, ApiError> {
    let head = sqlx::query_as::<_, Head>(
        "SELECT d.owner_agent_id,d.owner_user_id,d.title,d.keywords,d.metadata,d.content_hash,
            d.summary_content,d.summary_source_text,d.summary_generated,d.summary_media_type
         FROM public.documents d JOIN public.share_configs s ON s.id=d.share_id AND s.resource_kind='document'
         WHERE d.id=$1 AND d.document_format='text' AND d.deleted_at IS NULL AND s.deleted_at IS NULL
         FOR UPDATE OF d,s",
    ).bind(document).fetch_optional(&mut *db).await?
        .ok_or_else(|| error(StatusCode::NOT_FOUND, "Document not found."))?;
    let snapshot = snapshot(db, document, editor.user, editor.selected, editor.global)
        .await?
        .ok_or_else(|| error(StatusCode::NOT_FOUND, "Document not found."))?;
    snapshot.verify(&edit, prepared.content.is_some())?;
    if snapshot.deletion_protected != prepared.protected
        || snapshot.goal_managed != prepared.goal_managed
    {
        return Err(error(StatusCode::CONFLICT, CONFLICT));
    }
    let title = edit.title.as_deref().map(title).transpose()?;
    if !matches!(publication, Publication::Goal | Publication::SystemTitle)
        && snapshot.goal_managed
        && title.is_some_and(|title| title != head.title)
    {
        return Err(error(StatusCode::FORBIDDEN, GOAL_TITLE));
    }
    let keywords = edit
        .keywords
        .map(super::data_lifecycle::native_edit::normalize_keywords)
        .transpose()?
        .map(|values| json!(values));
    let manifest = if let Some(content) = &prepared.content {
        // Validate against the locked, current document. Earlier client state
        // cannot supply another document's manifest or restore revoked rights.
        let quota = source_limit(stored_value_in(&mut *db, "MEMORY_RESOURCE_MAX_BYTES").await?);
        check_size(&content.html, quota)?;
        Some(
            attachments::reconcile(document, &head.metadata, &content.images).map_err(
                |detail| {
                    if detail == attachments::FORBIDDEN {
                        error(StatusCode::FORBIDDEN, detail)
                    } else {
                        invalid(detail)
                    }
                },
            )?,
        )
    } else {
        None
    };
    let content = prepared
        .content
        .as_ref()
        .filter(|content| content.digest != head.content_hash);
    let manifest_changed = manifest
        .as_ref()
        .is_some_and(|manifest| manifest.metadata != head.metadata);
    let changed = edit.properties_changed
        || title.is_some_and(|title| title != head.title)
        || keywords
            .as_ref()
            .is_some_and(|keywords| *keywords != head.keywords)
        || manifest_changed
        || content.is_some();
    if !changed {
        return Ok(false);
    }
    if let Some(manifest) = &manifest
        && (manifest_changed || content.is_some())
    {
        attachments::sync_rows(db, document, manifest).await?;
    }

    let search = if let Some(content) = content {
        Some(summary_projection(db, &head, &content.search_text).await?)
    } else {
        None
    };
    let pointer = content.map(|_| Uuid::new_v4().to_string());
    let (revision, lock_version): (i32, i32) = sqlx::query_as(
        "UPDATE public.documents SET title=COALESCE($2,title),keywords=COALESCE($3,keywords),
            metadata=COALESCE($4,metadata),content=COALESCE($5,content),content_hash=COALESCE($6,content_hash),
            resource_id=COALESCE($7,resource_id),size_bytes=COALESCE($8,size_bytes),
            search_text=COALESCE($9,search_text),summary_pending=COALESCE($10,summary_pending),
            thumbnail_id=CASE WHEN $5::text IS NULL THEN thumbnail_id ELSE NULL END,
            revision=revision+CASE WHEN $5::text IS NULL THEN 0 ELSE 1 END,
            lock_version=lock_version+1,updated_by=$11,updated_at=clock_timestamp()
         WHERE id=$1 RETURNING revision,lock_version",
    ).bind(document).bind(title).bind(keywords).bind(manifest.as_ref().map(|manifest| &manifest.metadata))
        .bind(content.map(|content| &content.html)).bind(content.map(|content| &content.digest)).bind(pointer)
        .bind(content.map(|content| content.html.len() as i64)).bind(search.as_ref().map(|(search,_)| search))
        .bind(search.as_ref().map(|(_,pending)| pending)).bind((!matches!(publication,Publication::Tool{..}|Publication::SystemTitle)).then_some(editor.user))
        .fetch_one(&mut *db).await?;
    if content.is_some() {
        // The reference falls back to the authenticated user for HTTP edits,
        // including a manager acting through a selected Agent.
        if let Publication::Tool {
            agent,
            work,
            append,
        } = publication
        {
            revisions::stage_attributed(db, document, revision, None, Some(agent), work, append)
                .await?;
        } else {
            revisions::stage(db, document, revision, Some(editor.user)).await?;
        }
    }
    websocket::notify(db, crate::app::document::events::UPDATED, None, json!({
        "id":document,"node_kind":"document","owner_agent_id":head.owner_agent_id,
        "owner_user_id":head.owner_user_id,"revision":revision,"lock_version":lock_version,
        "media_type":snapshot.media_type,"content_profile":if snapshot.deletion_protected { "rich-text" } else { "document" },
        "content_profile_version":snapshot.content_profile_version,
    })).await?;
    Ok(true)
}

async fn snapshot(
    db: &mut PgConnection,
    document: Uuid,
    user: i32,
    selected: Option<i32>,
    global: bool,
) -> Result<Option<Snapshot>, sqlx::Error> {
    sqlx::query_as(POLICY)
        .bind(document)
        .bind(user)
        .bind(selected)
        .bind(false)
        .bind(global)
        .bind(false)
        .fetch_optional(db)
        .await
}

async fn summary_projection(
    db: &mut PgConnection,
    head: &Head,
    text: &str,
) -> Result<(String, bool), ApiError> {
    use super::summary_source::{collapse, editorial_text};
    let summary = head
        .summary_content
        .as_deref()
        .map(|source| {
            if head.summary_media_type == "text/html" {
                editorial_text(source).unwrap_or_default()
            } else {
                source.to_owned()
            }
        })
        .unwrap_or_default();
    let mut projected = text.to_owned();
    if !summary.is_empty() {
        projected.push('\n');
        projected.push_str(&summary);
    }
    let current = collapse(text);
    let min: usize = stored_value_in(db, "DREAM_RESOURCE_SUMMARY_MIN_CHARS")
        .await?
        .and_then(|value| value.parse().ok())
        .unwrap_or(1000);
    let pending = current.chars().count() > min
        && (summary.trim().is_empty()
            || head.summary_generated
                && head.summary_source_text.as_deref() != Some(current.as_str()));
    Ok((projected, pending))
}

pub(super) fn title(value: &str) -> Result<&str, ApiError> {
    let title = value.trim();
    if title.is_empty() || title.chars().count() > 500 || title.contains('\0') || !safe_text(title)
    {
        return Err(invalid("Invalid Document title."));
    }
    Ok(title)
}

pub(super) fn source_limit(value: Option<String>) -> usize {
    value
        .and_then(|value| value.trim().parse::<usize>().ok())
        .filter(|limit| *limit >= 1024)
        .unwrap_or(QUOTA_DEFAULT)
}

fn check_size(value: &str, quota: usize) -> Result<(), ApiError> {
    if value.len() > quota {
        return Err(invalid(format!(
            "Document exceeds the configured {quota}-byte resource quota"
        )));
    }
    Ok(())
}

fn invalid(detail: impl std::fmt::Display) -> ApiError {
    error(StatusCode::UNPROCESSABLE_ENTITY, detail)
}
fn error(status: StatusCode, detail: impl std::fmt::Display) -> ApiError {
    ApiError::new(status, detail.to_string())
}
