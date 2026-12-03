//! Revision-fenced saves of the ordinary signed WASM Document payload.

use base64::{Engine as _, engine::general_purpose::STANDARD};
use galaris_database::{Error, PgRow, Postgres, Row, Transaction, query};
use galaris_storage::managed_write::Published;
use serde::Deserialize;
use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::{
    attachments::{self, Reader},
    formats::Registry,
    standalone_edit::search_and_summary,
    standalone_read,
};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Request {
    expected_revision: i32,
    expected_lock_version: Option<i32>,
    payload: Payload,
    content_type: Option<String>,
    media_type: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Payload {
    base64: String,
    text: Option<String>,
}

pub enum Rejection {
    Missing,
    Denied,
    Unsupported,
    TooLarge,
    Invalid(&'static str),
    FormatConflict,
    RevisionConflict { expected: i32, current: i32 },
    LockConflict,
}

pub struct Input {
    pub bytes: Vec<u8>,
    pub fence: Fence,
}

pub struct Fence {
    expected_revision: i32,
    expected_lock_version: Option<i32>,
    media_type: Option<String>,
}

impl Request {
    pub fn from_json(raw: Value, maximum: usize) -> Result<Input, Rejection> {
        let body: Self = serde_json::from_value(raw)
            .map_err(|_| Rejection::Invalid("Invalid Document binary editor body"))?;
        if body.expected_revision < 1 || body.expected_lock_version.is_some_and(|value| value < 1) {
            return Err(Rejection::Invalid(
                "A positive Document revision is required",
            ));
        }
        if body
            .content_type
            .as_deref()
            .is_some_and(|value| value != "binary")
        {
            return Err(Rejection::FormatConflict);
        }
        if body.payload.text.is_some() {
            return Err(Rejection::Invalid(
                "A binary Document requires only base64 content",
            ));
        }
        if body.payload.base64.len() > maximum.div_ceil(3).saturating_mul(4) {
            return Err(Rejection::TooLarge);
        }
        let bytes = STANDARD
            .decode(body.payload.base64)
            .map_err(|_| Rejection::Invalid("Invalid base64 Document content"))?;
        if bytes.len() > maximum {
            return Err(Rejection::TooLarge);
        }
        Ok(Input {
            bytes,
            fence: Fence {
                expected_revision: body.expected_revision,
                expected_lock_version: body.expected_lock_version,
                media_type: body.media_type,
            },
        })
    }
}

#[derive(Clone, PartialEq, Eq)]
pub struct Format {
    pub code: String,
    pub version: u32,
    pub media_type: String,
}

pub struct Locked {
    row: PgRow,
    digest: String,
    format: Format,
}

impl Locked {
    pub fn format(&self) -> &Format {
        &self.format
    }

    pub fn filename(&self) -> Result<&str, Error> {
        self.row.try_get("filename")
    }

    pub fn unchanged(&self, approved: &Approved) -> bool {
        self.digest == approved.content_digest
    }
}

/// Check the exact revision and caller's live sharing scope before operating
/// on the codec. Previously sealed binary history must remain self-contained.
pub async fn lock(
    tx: &mut Transaction<'_, Postgres>,
    actor: Reader,
    id: &str,
    fence: &Fence,
) -> Result<Result<Locked, Rejection>, Error> {
    let Some(row) = query(
        "SELECT d.revision,d.lock_version,d.content_hash,d.document_format,d.format_version,d.media_type,
                coalesce(d.filename,d.title) AS filename,d.thumbnail_id::text,d.summary_content,
                d.summary_resource_id,d.summary_provider_code,d.summary_size_bytes,d.summary_media_type,
                d.summary_generated,d.summary_source_text,
                (d.storage_kind='file' AND d.content_type='binary' AND d.provider_code='native'
                   AND NOT d.deletion_protected AND d.file_id IS NOT NULL AND d.resource_id=d.file_id::text
                   AND EXISTS (SELECT FROM public.document_revisions r
                     WHERE r.document_id=d.id AND r.revision=d.revision AND r.document_content_version
                       AND r.file_id=d.file_id AND r.content_hash=d.content_hash AND r.storage_kind='file')
                ) AS ordinary
         FROM public.documents d WHERE d.id=$1::text::uuid AND d.deleted_at IS NULL
         FOR NO KEY UPDATE",
    ).bind(id).fetch_optional(&mut **tx).await? else {
        return Ok(Err(Rejection::Missing));
    };
    if attachments::permitted(tx, actor, id, true).await? != Some(true) {
        return Ok(Err(Rejection::Denied));
    }
    if !row.try_get::<bool, _>("ordinary")? {
        return Ok(Err(Rejection::Unsupported));
    }
    let current: i32 = row.try_get("revision")?;
    if fence.expected_revision != current {
        return Ok(Err(Rejection::RevisionConflict {
            expected: fence.expected_revision,
            current,
        }));
    }
    let version: i32 = row.try_get("lock_version")?;
    if fence
        .expected_lock_version
        .is_some_and(|expected| expected != version)
    {
        return Ok(Err(Rejection::LockConflict));
    }
    let media_type: String = row.try_get("media_type")?;
    if fence
        .media_type
        .as_ref()
        .is_some_and(|requested| *requested != media_type)
    {
        return Ok(Err(Rejection::FormatConflict));
    }
    let Ok(format_version) = u32::try_from(row.try_get::<i32, _>("format_version")?) else {
        return Ok(Err(Rejection::FormatConflict));
    };
    let format = Format {
        code: row.try_get("document_format")?,
        version: format_version,
        media_type,
    };
    Ok(Ok(Locked {
        digest: row.try_get("content_hash")?,
        row,
        format,
    }))
}

pub struct Approved {
    pub archive_digest: String,
    pub format: Format,
    content_digest: String,
    search: String,
}

/// The trusted registry chooses the codec for the persisted format, not a
/// revision, publisher or media type named by the request. The caller runs
/// this bounded WASM work on a blocking worker, before storage publication.
pub fn qualify(
    mut registry: Registry,
    format: Format,
    bytes: &[u8],
) -> Result<Approved, Rejection> {
    let binary = registry
        .take_binary(&format.code)
        .filter(|codec| codec.version == format.version && codec.media_type == format.media_type)
        .ok_or(Rejection::FormatConflict)?;
    let search = binary
        .codec
        .extract(bytes)
        .map_err(|_| Rejection::Invalid("Document content was rejected by the signed codec"))?;
    Ok(Approved {
        archive_digest: binary.archive_digest,
        format,
        content_digest: format!("{:x}", Sha256::digest(bytes)),
        search,
    })
}

pub async fn unchanged(tx: &mut Transaction<'_, Postgres>, id: &str) -> Result<Value, Error> {
    standalone_read::mutation_receipt(tx, id, true).await
}

pub struct Saved {
    pub metadata: Value,
    pub revision: i32,
    pub lock_version: i32,
}

/// This release has been revalidated and the Document write fence held inside
/// Storage's publication transaction. Write the new immutable revision now,
/// without using or replacing the independent coalesced Text history worker.
pub async fn save(
    tx: &mut Transaction<'_, Postgres>,
    id: &str,
    actor_user: i32,
    locked: Locked,
    approved: Approved,
    file: &Published,
) -> Result<Result<Saved, Rejection>, Error> {
    if locked.format != approved.format || locked.unchanged(&approved) {
        return Ok(Err(Rejection::FormatConflict));
    }
    let Some((search, pending)) = search_and_summary(tx, &locked.row, &approved.search).await?
    else {
        return Ok(Err(Rejection::Unsupported));
    };
    let increment = if locked
        .row
        .try_get::<Option<&str>, _>("thumbnail_id")?
        .is_some()
    {
        2
    } else {
        1
    };
    let written = query(
        "WITH changed AS (
            UPDATE public.documents d SET file_id=f.id,resource_id=f.id::text,content_hash=f.sha256,
                size_bytes=f.size_bytes,revision=d.revision+1,lock_version=d.lock_version+$3,thumbnail_id=NULL,
                search_text=$4,summary_pending=$5,updated_by=$6,updated_at=clock_timestamp()
            FROM public.files f WHERE d.id=$1::text::uuid AND f.id=$2::text::uuid
              AND f.sha256=$7 AND f.media_type=d.media_type
            RETURNING d.*
        ), sealed AS (
            INSERT INTO public.document_revisions (id,document_id,revision,provider_code,resource_id,file_id,
                content_hash,document_content_version,content_type,media_type,content_profile_version,format_version,
                filename,title,metadata,temporal,author_user_id,storage_kind)
            SELECT gen_random_uuid(),id,revision,provider_code,resource_id,file_id,content_hash,true,
                content_type,media_type,content_profile_version,format_version,filename,title,metadata,
                temporal,$6,storage_kind FROM changed
        )
        SELECT revision,lock_version FROM changed",
    )
    .bind(id).bind(&file.id).bind(increment).bind(search).bind(pending).bind(actor_user)
    .bind(approved.content_digest).fetch_one(&mut **tx).await?;
    let metadata = standalone_read::mutation_receipt(tx, id, true).await?;
    Ok(Ok(Saved {
        metadata,
        revision: written.try_get("revision")?,
        lock_version: written.try_get("lock_version")?,
    }))
}
