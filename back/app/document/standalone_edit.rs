//! Versioned autosave of an ordinary native Text document.

use std::{collections::HashSet, sync::LazyLock};

use galaris_database::{Error, PgRow, Postgres, Row, Transaction, query, query_scalar};
use galaris_editorial::{Profile, casefold, normalize_html, visible_text};
use regex::Regex;
use serde::Deserialize;
use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::{
    attachments::{self, Reader},
    dbadmin::{editorial_space, text_summary_pending},
    standalone_create::unsafe_metadata,
    standalone_read, standalone_revision_worker,
};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Request {
    expected_revision: i32,
    expected_lock_version: i32,
    payload: Option<Payload>,
    title: Option<String>,
    keywords: Option<Vec<String>>,
    content_type: Option<String>,
    media_type: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Payload {
    text: String,
}

pub struct Autosave {
    revision: i32,
    lock_version: i32,
    content: Option<TextBody>,
    title: Option<String>,
    keywords: Option<Value>,
}

struct TextBody {
    html: String,
    search: String,
    digest: String,
    raw_bytes: usize,
}

pub enum Rejection {
    Invalid(&'static str),
    Unsupported,
    Missing,
    Denied,
    RevisionConflict { expected: i32, current: i32 },
    LockConflict,
}

impl Request {
    pub fn prepare(self, maximum: usize) -> Result<Autosave, Rejection> {
        if self.expected_revision < 1 || self.expected_lock_version < 1 {
            return Err(Rejection::Invalid(
                "A positive Document revision and lock version are required",
            ));
        }
        if self
            .content_type
            .as_deref()
            .is_some_and(|kind| kind != "text")
            || self
                .media_type
                .as_deref()
                .is_some_and(|media| media != "text/html")
        {
            return Err(Rejection::Unsupported);
        }
        if self.payload.is_none() && self.title.is_none() && self.keywords.is_none() {
            return Err(Rejection::Unsupported);
        }
        if self
            .title
            .as_deref()
            .is_some_and(|title| title.is_empty() || title.chars().count() > 500)
        {
            return Err(Rejection::Invalid(
                "Document title must contain 1 to 500 characters",
            ));
        }
        if self
            .keywords
            .as_ref()
            .is_some_and(|keywords| keywords.len() > 50)
        {
            return Err(Rejection::Invalid(
                "A Document can have at most 50 keywords",
            ));
        }
        if self
            .title
            .iter()
            .chain(self.keywords.iter().flatten())
            .any(|field| unsafe_metadata(field))
        {
            return Err(Rejection::Invalid(
                "Memory content contains credential-like material; redact it before storing.",
            ));
        }
        let keywords = self.keywords.map(|values| {
            // Same stable Unicode deduplication as resource_service._keywords.
            let mut seen = HashSet::new();
            Value::Array(
                values
                    .into_iter()
                    .filter_map(|raw| {
                        let display: String = raw
                            .trim_matches(editorial_space)
                            .chars()
                            .take(100)
                            .collect();
                        (!display.is_empty() && seen.insert(casefold(&display)))
                            .then_some(Value::String(display))
                    })
                    .collect(),
            )
        });
        let content = self
            .payload
            .map(|payload| TextBody::prepare(payload.text, maximum))
            .transpose()?;
        Ok(Autosave {
            revision: self.expected_revision,
            lock_version: self.expected_lock_version,
            content,
            title: self.title,
            keywords,
        })
    }

    pub fn recognized(input: &Value) -> bool {
        input.as_object().is_some_and(|fields| {
            fields.keys().all(|field| {
                matches!(
                    field.as_str(),
                    "expected_revision"
                        | "expected_lock_version"
                        | "payload"
                        | "title"
                        | "keywords"
                        | "content_type"
                        | "media_type"
                )
            })
        })
    }
}

impl TextBody {
    fn prepare(raw: String, maximum: usize) -> Result<Self, Rejection> {
        if raw.len() > maximum {
            return Err(Rejection::Invalid(
                "Document exceeds the configured resource quota",
            ));
        }
        let html = normalize_html(&raw, Profile::Document, true)
            .map_err(|_| Rejection::Invalid("Invalid Document HTML fragment"))?;
        if outside_fragment(&raw) || outside_fragment(&html) {
            return Err(Rejection::Unsupported);
        }
        if unsafe_metadata(&html) {
            return Err(Rejection::Invalid(
                "Memory content contains credential-like material; redact it before storing.",
            ));
        }
        let search = visible_text(&html, false)
            .map_err(|_| Rejection::Invalid("Invalid Document HTML fragment"))?;
        let digest = format!("{:x}", Sha256::digest(html.as_bytes()));
        Ok(Self {
            html,
            search,
            raw_bytes: raw.len(),
            digest,
        })
    }
}

fn outside_fragment(html: &str) -> bool {
    // This profile neither creates an embedded application nor rewrites any
    // attachment manifest, including when a caller removes existing markup.
    static INTERACTIVE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
        r"(?i)<\s*/?\s*(img|picture|script|iframe|style|link|html|head|body|video|audio|source|object|embed|canvas|svg|form|input|button)(?:[\s/>])|\s(?:on[a-z]+|data-(?:dataset[^\s=]*|galaris-chart|html-page))\s*=",
    ).expect("constant unsupported Document feature pattern")
    });
    INTERACTIVE.is_match(html)
}

pub struct Receipt {
    pub metadata: Value,
    /// Only actual writes trigger downstream effects and Socket wakeups.
    pub update: Option<i32>,
}

pub async fn update(
    tx: &mut Transaction<'_, Postgres>,
    id: &str,
    actor: Reader,
    author: i32,
    edit: Autosave,
    maximum: usize,
) -> Result<Result<Receipt, Rejection>, Error> {
    let Some(row) = query(
        "SELECT d.revision,d.lock_version,d.content_hash,d.content,d.title,d.keywords,d.metadata,d.thumbnail_id::text,
               d.summary_content,d.summary_resource_id,d.summary_provider_code,d.summary_size_bytes,
               d.summary_media_type,d.summary_generated,d.summary_source_text,
               (d.document_format='text' AND d.content_type='text' AND d.media_type='text/html'
                 AND d.provider_code='native' AND d.storage_kind='text'
                 AND d.format_version=1 AND d.content_profile_version=1 AND NOT d.deletion_protected
                 AND NOT EXISTS (SELECT FROM public.dataset_aliases a WHERE a.legacy_document_id=d.id)
                 AND NOT EXISTS (SELECT FROM public.document_attachments a WHERE a.document_id=d.id AND a.active)
               ) AS ordinary
         FROM public.documents d WHERE d.id=$1::text::uuid AND d.deleted_at IS NULL
         FOR NO KEY UPDATE",
    ).bind(id).fetch_optional(&mut **tx).await?
    else { return Ok(Err(Rejection::Missing)); };

    // A readable table row alone does not grant writes. Hold the shared
    // Document/Team ACL fence before reaching this query.
    if attachments::permitted(tx, actor, id, true).await? != Some(true) {
        return Ok(Err(Rejection::Denied));
    }
    let actual: i32 = row.try_get("revision")?;
    if actual != edit.revision {
        return Ok(Err(Rejection::RevisionConflict {
            expected: edit.revision,
            current: actual,
        }));
    }
    let lock: i32 = row.try_get("lock_version")?;
    if lock != edit.lock_version {
        return Ok(Err(Rejection::LockConflict));
    }
    if edit
        .content
        .as_ref()
        .is_some_and(|body| body.raw_bytes > maximum || body.html.len() > maximum)
    {
        return Ok(Err(Rejection::Invalid(
            "Document exceeds the configured resource quota",
        )));
    }
    let metadata: Value = row.try_get("metadata")?;
    let ordinary_meta = metadata.is_object()
        && metadata.get("goal_document_kind").is_none()
        && [
            "document_attachments",
            "retained_document_attachments",
            "content_images",
        ]
        .into_iter()
        .all(|field| {
            metadata
                .get(field)
                .is_none_or(|value| value.as_array().is_some_and(Vec::is_empty))
        });
    if !row.try_get::<Option<bool>, _>("ordinary")?.unwrap_or(false)
        || !ordinary_meta
        || row
            .try_get::<Option<&str>, _>("content")?
            .is_none_or(outside_fragment)
    {
        return Ok(Err(Rejection::Unsupported));
    }

    let current_digest: &str = row.try_get("content_hash")?;
    let current_title: &str = row.try_get("title")?;
    let current_keywords: Value = row.try_get("keywords")?;
    let initialise_images = edit.content.is_some() && metadata.get("content_images").is_none();
    let content_changed = edit.content.filter(|body| body.digest != current_digest);
    let title = edit.title.filter(|title| title != current_title);
    let keywords = edit
        .keywords
        .filter(|keywords| *keywords != current_keywords);
    if content_changed.is_none() && title.is_none() && keywords.is_none() && !initialise_images {
        let metadata = standalone_read::mutation_receipt(tx, id, true).await?;
        return Ok(Ok(Receipt {
            metadata,
            update: None,
        }));
    }

    let version = if let Some(content) = content_changed {
        let Some((search, pending)) = search_and_summary(tx, &row, &content.search).await? else {
            return Ok(Err(Rejection::Unsupported));
        };
        // A pre-existing thumbnail adds the second ORM version bump in the
        // compatibility path. In both paths the old image is no longer live.
        let increments = if row.try_get::<Option<&str>, _>("thumbnail_id")?.is_some() {
            2
        } else {
            1
        };
        let result = query(
            "UPDATE public.documents SET content=$2,content_hash=$3,size_bytes=octet_length($2),
             resource_id=gen_random_uuid()::text,revision=revision+1,lock_version=lock_version+$4,
             metadata=jsonb_set(metadata,'{content_images}','[]'::jsonb),thumbnail_id=NULL,
             search_text=$5,summary_pending=$6,updated_by=$7,updated_at=clock_timestamp(),
             title=coalesce($8,title),keywords=coalesce($9,keywords)
             WHERE id=$1::text::uuid RETURNING revision,lock_version",
        )
        .bind(id)
        .bind(content.html)
        .bind(content.digest)
        .bind(increments)
        .bind(search)
        .bind(pending)
        .bind(author)
        .bind(title)
        .bind(keywords)
        .fetch_one(&mut **tx)
        .await?;
        let revision = result.try_get("revision")?;
        standalone_revision_worker::stage(tx, id, revision, author).await?;
        result.try_get("lock_version")?
    } else {
        // Metadata fields share the write fence and lock version, but cannot
        // create a content revision, extend its timer, or clear a thumbnail.
        query_scalar(
            "UPDATE public.documents SET
             metadata=CASE WHEN $3 THEN jsonb_set(metadata,'{content_images}','[]'::jsonb) ELSE metadata END,
             title=coalesce($4,title),keywords=coalesce($5,keywords),
             lock_version=lock_version+1,updated_by=$2,updated_at=clock_timestamp()
             WHERE id=$1::text::uuid RETURNING lock_version",
        ).bind(id).bind(author).bind(initialise_images).bind(title).bind(keywords).fetch_one(&mut **tx).await?
    };
    let metadata = standalone_read::mutation_receipt(tx, id, true).await?;
    Ok(Ok(Receipt {
        metadata,
        update: Some(version),
    }))
}

pub(super) async fn search_and_summary(
    tx: &mut Transaction<'_, Postgres>,
    row: &PgRow,
    normal: &str,
) -> Result<Option<(String, bool)>, Error> {
    let mut search: String = normal.chars().take(2_000_000).collect();
    let mut summary_present = false;
    if !row.try_get::<&str, _>("summary_resource_id")?.is_empty() {
        let content = row.try_get::<Option<&str>, _>("summary_content")?;
        if content.is_none() && row.try_get::<i64, _>("summary_size_bytes")? != 0
            || row.try_get::<&str, _>("summary_provider_code")? != "native"
        {
            return Ok(None);
        }
        let summary = content.unwrap_or_default();
        let Ok(visible) = visible_text(summary, false) else {
            return Ok(None);
        };
        summary_present = if row.try_get::<&str, _>("summary_media_type")? == "text/plain" {
            !summary.trim_matches(editorial_space).is_empty()
        } else {
            !visible.trim_matches(editorial_space).is_empty()
        };
        search.push('\n');
        search.push_str(&visible);
    }
    let pending = text_summary_pending(
        tx,
        normal,
        summary_present,
        row.try_get("summary_generated")?,
        row.try_get("summary_source_text")?,
    )
    .await?;
    Ok(Some((search, pending)))
}
