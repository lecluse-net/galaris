//! Authorized recovery of the exact native Document source, without a codec.

use galaris_database::{Error, PgConnection, Row, query};

use crate::{
    standalone_read::{ReadFault, body},
    standalone_read_acl as acl,
};

pub struct Source {
    pub bytes: Vec<u8>,
    pub media_type: String,
}

/// A selected Agent is already proved to be managed in the caller's role.
/// No Agent selection means the Human's own authority, not the union of the
/// Human and their Agents. The caller owns a single read-only snapshot.
pub async fn read(
    db: &mut PgConnection,
    user: i32,
    agent: Option<i32>,
    id: &str,
    revision: Option<i32>,
    maximum: usize,
    conversion_requested: bool,
) -> Result<Result<Source, ReadFault>, Error> {
    let candidates = agent.as_slice();
    let Some(resource) = acl::resource(db, id, user, Some(candidates)).await? else {
        return Ok(Err(ReadFault::DocumentMissing));
    };
    if !resource
        .rights
        .iter()
        .any(|right| right.agent == agent && right.read)
    {
        return Ok(Err(ReadFault::SummaryDenied));
    }
    if conversion_requested || resource.format == "dataset" {
        // The legacy adapter's Data source is not the old alias payload. A
        // requested conversion also cannot be answered with unmodified bytes.
        return Ok(Err(ReadFault::Unsupported));
    }
    let Some(row) = query(SOURCE)
        .bind(id)
        .bind(revision)
        .fetch_optional(&mut *db)
        .await?
    else {
        return Ok(Err(ReadFault::RevisionMissing));
    };
    match body(db, &row, maximum).await? {
        Ok(bytes) => Ok(Ok(Source {
            bytes,
            media_type: row.try_get("media_type")?,
        })),
        Err(fault) => Ok(Err(fault)),
    }
}

// Current source is live even before its history timer seals it. Otherwise
// select that exact stored row, not the public list of restorable checkpoints.
// A historical source keeps its own MIME. Active registry selections cannot
// reinterpret, convert or deny the bytes left by a withdrawn format.
const SOURCE: &str = "
SELECT d.provider_code,d.resource_id,d.content,d.file_id::text,d.content_hash,d.media_type
FROM public.documents d WHERE d.id=$1::text::uuid AND d.deleted_at IS NULL
  AND ($2::integer IS NULL OR d.revision=$2)
UNION ALL
SELECT r.provider_code,r.resource_id,r.content,r.file_id::text,r.content_hash,r.media_type
FROM public.document_revisions r
JOIN public.documents d ON d.id=r.document_id AND d.deleted_at IS NULL
WHERE d.id=$1::text::uuid AND r.revision=$2 AND d.revision<>$2";
