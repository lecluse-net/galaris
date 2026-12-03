//! Reauthorize a saved native Text Document result, never reading its live body.

use std::io::{BufRead, Write};

use galaris_database::{Connection, Error, PgConnection, Postgres, Row, Settings, Transaction, query, query_scalar};
use galaris_editorial::file_html_blocks;
use galaris_runtime_protocol::{receive, send};
use galaris_storage::legacy_read::native_resource_id;
use serde::Deserialize;
use serde_json::json;
use sha2::{Digest, Sha256};

use crate::attachments::{self, Reader};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    database: Settings,
    agent_id: i32,
    document_id: String,
    revision: i32,
    content_sha256: String,
    document_page: Option<Page>,
}

impl Request {
    fn canonical(&self) -> bool {
        canonical_revision(self.agent_id, &self.document_id, self.revision, &self.content_sha256)
            && self.document_page.as_ref().is_none_or(Page::canonical)
    }
}

fn canonical_revision(agent_id: i32, document: &str, revision: i32, content_sha256: &str) -> bool {
    agent_id > 0 && revision > 0 && hex_digest(content_sha256)
        && native_resource_id(document).as_deref() == Ok(document)
}

fn hex_digest(value: &str) -> bool {
    value.len() == 64 && value.bytes().all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

fn digest(bytes: impl AsRef<[u8]>) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Page {
    offset: usize,
    max_chars: usize,
    start: usize,
    end: usize,
    total: usize,
    blocks_sha256: String,
}

impl Page {
    fn canonical(&self) -> bool {
        self.offset <= i32::MAX as usize && (1..=20_000).contains(&self.max_chars)
            && self.start == self.offset.min(self.total) && self.start <= self.end && self.end <= self.total
            && (self.start < self.end || self.end == self.total)
            && hex_digest(&self.blocks_sha256)
    }

    fn matches(&self, source: &str, archive_digest: &str, receipt_digest: &str) -> bool {
        if digest(source) != archive_digest {
            return false;
        }
        let Ok(blocks) = file_html_blocks(source) else { return false };
        let blocks: Vec<_> = blocks.collect();
        // Restrict this historical path to canonical Text storage. A format
        // normalization or a lossy difference in block rendering is not proof.
        if blocks.len() != self.total || blocks.concat() != source {
            return false;
        }
        let mut length = 0;
        let consumed = blocks[self.start..].iter().take_while(|block| {
            length += block.chars().count();
            length <= self.max_chars
        }).count();
        if self.start + consumed != self.end {
            return false;
        }
        let page = &blocks[self.start..self.end];
        digest(page.concat()) == receipt_digest
            && serde_json::to_vec(page).is_ok_and(|bytes| digest(bytes) == self.blocks_sha256)
    }
}

pub fn run(input: &mut impl BufRead, output: &mut impl Write) -> Result<(), String> {
    let request: Request = serde_json::from_value(receive(input)?)
        .map_err(|_| "invalid saved Document read request")?;
    if !request.canonical() {
        return send(output, json!({"authorized":false})).map_err(str::to_owned);
    }
    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build()
        .map_err(|_| "start saved Document read runtime")?;
    let authorized = runtime.block_on(authorize(request))?;
    send(output, json!({"authorized":authorized})).map_err(str::to_owned)
}

async fn authorize(request: Request) -> Result<bool, String> {
    let mut db = request.database.connect_read_only("galaris-document-read-receipt").await?;
    let diagnostic = |error| {
        galaris_dbadmin::native_action::sql_diagnostic(&request.database, "reauthorize saved Document read", &error)
    };
    let mut tx = db.begin().await.map_err(diagnostic)?;
    query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ READ ONLY")
        .execute(&mut *tx).await.map_err(diagnostic)?;
    let allowed = matches_revision(
        &mut tx, request.agent_id, &request.document_id, request.revision,
        &request.content_sha256, request.document_page.as_ref(),
    ).await.map_err(diagnostic)?;
    tx.commit().await.map_err(diagnostic)?;
    Ok(allowed)
}

/// Hold exact ownership or a direct agent grant through Task settlement.
/// Other ACL routes retain their history until their authority can be pinned.
pub async fn reauthorize_locked_whole(
    tx: &mut Transaction<'_, Postgres>, agent_id: i32, document: &str, revision: i32, content_sha256: &str,
) -> Result<bool, Error> {
    if !canonical_revision(agent_id, document, revision, content_sha256) { return Ok(false); }
    let row = query(
        "SELECT s.id::text AS share, d.owner_agent_id
           FROM public.documents d JOIN public.share_configs s ON s.id=d.share_id
          WHERE d.id=$1::text::uuid AND d.deleted_at IS NULL
            AND s.resource_kind='document' AND s.deleted_at IS NULL
          FOR SHARE OF d,s SKIP LOCKED",
    ).bind(document).fetch_optional(&mut **tx).await?;
    let Some(row) = row else { return Ok(false) };
    if row.try_get::<Option<i32>, _>("owner_agent_id")? != Some(agent_id)
        && query_scalar::<_, bool>(
            "SELECT true FROM public.share_grants WHERE share_id=$1::text::uuid AND agent_id=$2
              FOR SHARE SKIP LOCKED",
        ).bind(row.try_get::<&str, _>("share")?).bind(agent_id).fetch_optional(&mut **tx).await? != Some(true)
    { return Ok(false); }
    // Pin the historical revision metadata too; neither body is selected.
    if query_scalar::<_, bool>(
        "SELECT true FROM public.document_revisions WHERE document_id=$1::text::uuid
            AND revision=$2 FOR SHARE SKIP LOCKED",
    ).bind(document).bind(revision).fetch_optional(&mut **tx).await? != Some(true)
    { return Ok(false); }
    matches_revision(tx, agent_id, document, revision, content_sha256, None).await
}

async fn matches_revision(
    db: &mut PgConnection, agent_id: i32, document: &str, revision: i32, content_sha256: &str,
    document_page: Option<&Page>,
) -> Result<bool, Error> {
    if attachments::permitted(db, Reader::ManagedAgent(agent_id), document, false).await? != Some(true) {
        return Ok(false);
    }
    // A whole-document receipt still uses the immutable digest only. A page
    // requires the bounded archived body to prove its exact block boundaries.
    // The current Document body is never selected, even if its version matches.
    let archived = query(
        "SELECT r.content_hash AS revision_digest,
                CASE WHEN $4::bool THEN
                    CASE WHEN octet_length(r.content) <= 2097152 THEN r.content END
                END AS archive_body
         FROM public.documents d
         JOIN public.document_revisions r ON r.document_id = d.id AND r.revision = $2
         WHERE d.id = $1::text::uuid AND d.deleted_at IS NULL AND d.document_format = 'text'
           AND NOT d.deletion_protected AND d.revision >= r.revision
           AND d.provider_code = 'native' AND d.storage_kind = 'text' AND d.file_id IS NULL
           AND d.content_type = 'text' AND d.media_type = 'text/html' AND d.content_profile_version = 1
           AND r.document_content_version IS TRUE AND r.provider_code = 'native' AND r.storage_kind = 'text'
           AND r.file_id IS NULL AND r.content_type = 'text' AND r.media_type = 'text/html'
           AND r.content_profile_version = 1 AND ($4 OR r.content_hash = $3)",
    ).bind(document).bind(revision).bind(content_sha256)
        .bind(document_page.is_some()).fetch_optional(db).await?;
    let Some(archived) = archived else { return Ok(false) };
    let Some(page) = document_page else { return Ok(true) };
    let source: Option<&str> = archived.try_get("archive_body")?;
    let archive_digest: Option<&str> = archived.try_get("revision_digest")?;
    Ok(source.zip(archive_digest).is_some_and(|(source, archive_digest)| {
        page.matches(source, archive_digest, content_sha256)
    }))
}
