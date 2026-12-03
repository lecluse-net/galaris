//! Document-owned persistence of a new, empty Goal tracking record.

use std::collections::BTreeMap;

use galaris_database::{Error, PgConnection, Row, Settings, query, query_scalar};
use galaris_dbadmin::native_action::sql_diagnostic;
use galaris_storage::legacy_read::{native_resource_id, read_managed_text, read_native_text};
use sha2::{Digest, Sha256};

pub enum TrackingRead {
    Inline(String),
    OtherStorage,
    MissingOrInvalid,
}

/// Match one bound search term against the exact tracking pointer of a Goal
/// that has already passed resource authorization. The Goal page supplies the
/// fixed `goal` and `term` aliases; the term is never interpolated into SQL.
pub const PAGE_SEARCH_PREDICATE: &str = "EXISTS (
    SELECT 1 FROM public.documents document WHERE document.id=goal.tracking_document_id
      AND document.deleted_at IS NULL AND document.deletion_protected
      AND (document.title ILIKE term.pattern OR document.search_text ILIKE term.pattern)
)";

/// Read the page's current tracking texts on its authorized read-only
/// snapshot. Legacy native addresses read their live bytes, never an old
/// revision with an unrelated address or another domain's resource.
pub async fn read_page(
    connection: &mut PgConnection,
    ids: &[String],
) -> Result<BTreeMap<String, TrackingRead>, Error> {
    if ids.is_empty() {
        return Ok(BTreeMap::new());
    }
    let rows = query(
        "SELECT id::text,content_type,media_type,content,provider_code,resource_id,storage_kind,
                file_id::text,content_hash
           FROM public.documents WHERE id=ANY($1::text[]::uuid[]) AND deleted_at IS NULL",
    )
    .bind(ids)
    .fetch_all(connection)
    .await?;
    let mut result = BTreeMap::new();
    for row in rows {
        let id = row.try_get("id")?;
        let content_kind: &str = row.try_get("content_type")?;
        let media: &str = row.try_get("media_type")?;
        let read = if !(content_kind == "text" || media.starts_with("text/")) {
            TrackingRead::MissingOrInvalid
        } else if let Some(content) = row.try_get::<Option<String>, _>("content")? {
            TrackingRead::Inline(content)
        } else if row.try_get::<&str, _>("provider_code")? != "native" {
            TrackingRead::OtherStorage
        } else if let Ok(pointer) = native_resource_id(row.try_get("resource_id")?) {
            let file = row.try_get::<Option<&str>, _>("file_id")?;
            let storage = row.try_get::<&str, _>("storage_kind")?;
            let body = match (storage, file) {
                ("file", Some(file)) if file == pointer => {
                    tokio::task::spawn_blocking(move || read_managed_text(&pointer))
                        .await
                        .ok()
                }
                ("text", None) => tokio::task::spawn_blocking(move || read_native_text(&pointer))
                    .await
                    .ok(),
                _ => None,
            };
            let digest: &str = row.try_get("content_hash")?;
            match body {
                Some(Ok(text)) if format!("{:x}", Sha256::digest(text.as_bytes())) == digest => {
                    TrackingRead::Inline(text)
                }
                _ => TrackingRead::MissingOrInvalid,
            }
        } else {
            TrackingRead::MissingOrInvalid
        };
        result.insert(id, read);
    }
    Ok(result)
}

/// Read the live Text body of the exact tracking pointer of an already
/// authorized Goal. Like the existing Goal port, this is not a general
/// Document lookup or a grant to read other documents from a Goal.
pub async fn read_inline(connection: &mut PgConnection, id: &str) -> Result<TrackingRead, Error> {
    let row = query(
        "SELECT content_type, media_type, content
        FROM public.documents WHERE id = $1::text::uuid AND deleted_at IS NULL",
    )
    .bind(id)
    .fetch_optional(connection)
    .await?;
    let Some(row) = row else {
        return Ok(TrackingRead::MissingOrInvalid);
    };
    let content_type: &str = row.try_get("content_type")?;
    let media_type: &str = row.try_get("media_type")?;
    if !(content_type == "text" || media_type.starts_with("text/")) {
        return Ok(TrackingRead::MissingOrInvalid);
    }
    // Inline content is authoritative even when the record retains an old
    // provider identifier. A NULL body still requires that provider's port.
    Ok(match row.try_get::<Option<String>, _>("content")? {
        Some(content) => TrackingRead::Inline(content),
        None => TrackingRead::OtherStorage,
    })
}

/// Read a protected tracking snapshot from a caller-held Goal transaction.
/// A pointer is not a permission: it must still identify this Goal's document.
/// Legacy fallback is scoped to the same Document, never a generic content
/// lookup that could resolve another resource domain or owner.
pub async fn read_for_projection(
    connection: &mut PgConnection,
    database: &Settings,
    goal: &str,
    owner: i32,
    document: &str,
) -> Result<String, String> {
    let row = query(
        "SELECT content, resource_id, provider_code, storage_kind, file_id::text file_id, content_hash,
                CASE WHEN summary_provider_code='native' AND summary_resource_id=resource_id
                     THEN summary_content END AS matching_summary
         FROM public.documents WHERE id=$1::text::uuid AND deleted_at IS NULL
            AND owner_agent_id=$2 AND owner_user_id IS NULL AND deletion_protected
            AND metadata->>'goal_id'=$3 AND metadata->>'goal_document_kind'='tracking'
            AND (content_type='text' OR media_type LIKE 'text/%')
         FOR SHARE",
    ).bind(document).bind(owner).bind(goal).fetch_optional(&mut *connection).await
        .map_err(|error| sql_diagnostic(database, "lock the protected Goal tracking document", &error))?
        .ok_or("The Goal does not point to its own protected tracking document")?;
    if let Some(content) = row.get::<Option<String>, _>("content") {
        return Ok(content);
    }
    if row.get::<&str, _>("provider_code") != "native" {
        return Err("The Goal tracking document requires a non-native storage provider".into());
    }
    let pointer: &str = row.get("resource_id");
    let native_id = native_resource_id(pointer)?;
    let digest: &str = row.get("content_hash");
    // The authoritative inline snapshot wins even for rows whose old provider
    // code survived. Once off-row, verify the canonical digest before consuming
    // any revision or immutable file that resolves this historical address.
    let verify = |content: String| -> Result<String, String> {
        if format!("{:x}", Sha256::digest(content.as_bytes())) != digest {
            return Err(
                "Stored Goal tracking content does not match its canonical fingerprint".into(),
            );
        }
        Ok(content)
    };
    let revision: Option<String> = query_scalar(
        "SELECT content FROM public.document_revisions
         WHERE document_id=$1::text::uuid AND provider_code='native' AND resource_id=$2
             AND content IS NOT NULL AND content_hash=$3
         ORDER BY revision DESC LIMIT 1",
    )
    .bind(document)
    .bind(pointer)
    .bind(digest)
    .fetch_optional(&mut *connection)
    .await
    .map_err(|error| {
        sql_diagnostic(
            database,
            "read the Goal tracking document's own revision",
            &error,
        )
    })?;
    if let Some(content) = revision.or_else(|| row.get("matching_summary")) {
        return verify(content);
    }
    let file: Option<String> = row.get("file_id");
    let storage_kind: &str = row.get("storage_kind");
    let content = match (storage_kind, file) {
        ("file", Some(file)) if file == native_id => {
            tokio::task::spawn_blocking(move || read_managed_text(&file))
        }
        ("text", None) => tokio::task::spawn_blocking(move || read_native_text(&native_id)),
        _ => return Err("The Goal tracking document has an inconsistent storage address".into()),
    }
    .await
    .map_err(|_| "The Goal tracking storage read did not complete")??;
    verify(content)
}

const EMPTY_HASH: &str = "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";

/// Stage the protected Text and its first immutable revision. The Goal caller
/// owns the transaction and has already locked the owning Agent. There is no
/// external storage or notification on the initial empty inline body.
pub async fn create_empty(
    connection: &mut PgConnection,
    goal_id: &str,
    agent_id: i32,
    goal_title: &str,
) -> Result<String, Error> {
    query_scalar(
        "WITH policy AS (
            INSERT INTO public.share_configs (id, resource_kind)
            VALUES (pg_catalog.gen_random_uuid(), 'document') RETURNING id
        ), intent AS (
            INSERT INTO public.document_sharing_intents (share_id)
            SELECT id FROM policy
        ), document AS (
            INSERT INTO public.documents (
                id, title, provider_code, resource_id, content, content_hash,
                content_profile_version, owner_agent_id, keywords, metadata,
                deletion_protected, share_id, share_kind)
            SELECT pg_catalog.gen_random_uuid(), $1, 'native', pg_catalog.gen_random_uuid()::text,
                   '', $2, 1, $3, '[\"goal\",\"tracking\"]'::jsonb,
                   jsonb_build_object('goal_id', $4::text, 'goal_document_kind', 'tracking'),
                   true, policy.id, 'document'
            FROM policy RETURNING id, share_id, title, provider_code, resource_id, revision,
                content, content_hash, content_type, media_type, content_profile_version,
                format_version, metadata, owner_agent_id, storage_kind
        ), revision AS (
            INSERT INTO public.document_revisions (
                id, document_id, revision, provider_code, resource_id, content, content_hash,
                document_content_version, content_type, media_type, content_profile_version,
                format_version, title, metadata, author_agent_id, storage_kind)
            SELECT pg_catalog.gen_random_uuid(), id, revision, provider_code, resource_id, content,
                   content_hash, true, content_type, media_type, content_profile_version,
                   format_version, title, metadata, owner_agent_id, storage_kind FROM document
        ), access AS (
            INSERT INTO public.share_effective_access (share_id, agent_id, can_write)
            SELECT share_id, owner_agent_id, true FROM document
        )
        SELECT id::text FROM document",
    )
    .bind(format!("{goal_title} — Suivi"))
    .bind(EMPTY_HASH)
    .bind(agent_id)
    .bind(goal_id)
    .fetch_one(connection)
    .await
}
