//! Browser descriptors. An Agent's permission applies before any metadata is exposed.

use galaris_database::{Error, PgConnection, Row, query};
use galaris_storage::managed_read::registered_names;
use serde_json::{Value, json};

use crate::{
    attachments::{self, Reader},
    browser_listing,
};

pub enum Info<T> {
    Found(T),
    Unavailable,
    Changed,
    Unsupported,
}

impl<T> Info<T> {
    fn cast<U>(self) -> Info<U> {
        match self {
            Self::Found(_) => unreachable!("only unsuccessful descriptions can be cast"),
            Self::Unavailable => Info::Unavailable,
            Self::Changed => Info::Changed,
            Self::Unsupported => Info::Unsupported,
        }
    }
}

#[derive(PartialEq, Eq)]
pub struct DocumentInfo {
    pub title: String,
    pub media_type: String,
    pub size: i64,
    pub revision: i32,
    pub lock_version: i32,
    pub modified_at: Option<String>,
    pub can_write: bool,
    pub can_rename: bool,
    pub metadata: Value,
    content_hash: String,
}

/// Verify an inline native source in SQL without loading or returning its
/// bytes. File-backed and remote source integrity have separate owners and
/// are not silently represented as validated Documents by this read.
pub async fn document(
    db: &mut PgConnection,
    agent: i32,
    id: &str,
) -> Result<Info<DocumentInfo>, Error> {
    Ok(match inline_snapshot(db, agent, id, None).await? {
        Info::Found((info, _)) => Info::Found(info),
        failure => failure.cast(),
    })
}

/// Use the same authorization, content identity and SQL statement as info.
/// Body projection is optional so a recheck never allocates a second copy.
pub async fn inline_snapshot(
    db: &mut PgConnection,
    agent: i32,
    id: &str,
    max_bytes: Option<i64>,
) -> Result<Info<(DocumentInfo, Option<String>)>, Error> {
    let subject = Reader::ManagedAgent(agent);
    if attachments::permitted(db, subject, id, false).await? != Some(true) {
        return Ok(Info::Unavailable);
    }
    let row = query(
        "SELECT title, media_type, size_bytes, revision, lock_version, content_hash,
            CASE WHEN $2::bigint IS NOT NULL AND octet_length(content) <= $2 THEN content END AS selected_body,
            provider_code='native' AND storage_kind='text' AND content IS NOT NULL AS inline,
            CASE WHEN provider_code='native' AND storage_kind='text' AND content IS NOT NULL
                 THEN encode(sha256(convert_to(content,'UTF8')),'hex')=content_hash
                 ELSE false END AS unchanged,
            CASE WHEN updated_at IS NOT NULL THEN to_char(updated_at AT TIME ZONE 'UTC','YYYY-MM-DD\"T\"HH24:MI:SS') ||
                CASE WHEN to_char(updated_at AT TIME ZONE 'UTC','US')='000000' THEN ''
                     ELSE '.' || to_char(updated_at AT TIME ZONE 'UTC','US') END || '+00:00' END AS modified_at,
            coalesce(metadata->>'goal_document_kind' IN ('description','tracking'),false) AS goal_title,
            jsonb_build_object('temporal',temporal,'document_format',document_format,
                'format_version',format_version,'folder',coalesce(metadata->>'document_path',''),
                'content_profile',CASE WHEN deletion_protected THEN 'rich-text' ELSE 'document' END,
                'content_profile_version',content_profile_version,
                'offset_unit',CASE WHEN content_type='binary' THEN 'byte' WHEN media_type='text/html' THEN 'block' ELSE 'character' END,
                'node_kind','document') AS descriptor
         FROM public.documents WHERE id=$1::text::uuid AND deleted_at IS NULL",
    ).bind(id).bind(max_bytes).fetch_optional(&mut *db).await?;
    let Some(row) = row else {
        return Ok(Info::Unavailable);
    };
    if !row.try_get::<bool, _>("inline")? {
        return Ok(Info::Unsupported);
    }
    if !row.try_get::<bool, _>("unchanged")? {
        return Ok(Info::Changed);
    }
    let can_write = attachments::permitted(db, subject, id, true).await? == Some(true);
    Ok(Info::Found((
        DocumentInfo {
            title: row.try_get("title")?,
            media_type: row.try_get("media_type")?,
            size: row.try_get("size_bytes")?,
            revision: row.try_get("revision")?,
            lock_version: row.try_get("lock_version")?,
            modified_at: row.try_get("modified_at")?,
            can_write,
            can_rename: can_write && !row.try_get::<bool, _>("goal_title")?,
            metadata: row.try_get("descriptor")?,
            content_hash: row.try_get("content_hash")?,
        },
        row.try_get("selected_body")?,
    )))
}

/// An exact retained attachment is still describable. Only the live manifest
/// is listed by browser_listing, and neither operation grants access to bytes.
pub async fn attachment(
    db: &mut PgConnection,
    agent: i32,
    id: &str,
    file: &str,
) -> Result<Info<(attachments::Metadata, bool)>, Error> {
    let document = match document(db, agent, id).await? {
        Info::Found(document) => document,
        failure => return Ok(failure.cast()),
    };
    let entries = attachments::manifest(db, id, true).await?;
    let Some(mut item) = entries.into_iter().find(|entry| entry.id == file) else {
        return Ok(Info::Unavailable);
    };
    if let Some(name) = registered_names(db, &[item.id.clone()])
        .await?
        .remove(&item.id)
    {
        item.name = name;
    }
    Ok(Info::Found((item, document.can_write)))
}

pub async fn folder(
    db: &mut PgConnection,
    human: Option<i32>,
    agent: i32,
    id: &str,
) -> Result<Info<browser_listing::Ancestor>, Error> {
    let page = browser_listing::page(
        db,
        browser_listing::Collection::Folder(id),
        human,
        agent,
        0,
        1,
    )
    .await?;
    Ok(
        match page
            .ancestors
            .into_iter()
            .last()
            .filter(|folder| folder.id == id)
        {
            Some(folder) if page.available => Info::Found(folder),
            _ => Info::Unavailable,
        },
    )
}
