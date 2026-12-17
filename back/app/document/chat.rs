//! Document conversations require independent live rights for the current
//! human (or a managed Agent) and for the selected room's recipient.

use crate::core::{authorize, http::ApiError, user::Actor};
use axum::http::StatusCode;
use sqlx::{Postgres, Transaction};
use uuid::Uuid;

pub(crate) async fn chat_readers(
    db: &mut Transaction<'_, Postgres>,
    actor: &Actor,
    document: Uuid,
) -> Result<Vec<i32>, ApiError> {
    let denied = || ApiError::new(StatusCode::FORBIDDEN, "Document access denied.");
    if !authorize::lock_any(
        db,
        actor.user.id,
        actor.role_id,
        &["DOCUMENT_ACCESS", "DOCUMENT_EDIT", "DOCUMENT_ADMIN"],
    )
    .await?
    {
        return Err(denied());
    }
    let global =
        authorize::lock_any(db, actor.user.id, actor.role_id, &["AGENT_MANAGE_ALL"]).await?;
    // Enumerate all permitted recipients for this Document. The global flag
    // below applies only to the caller's management test. Chat independently
    // intersects recipients with its own dialogue and membership policies.
    let row = sqlx::query_as::<_, (bool, Vec<i32>)>(
        "WITH candidate AS (
            SELECT d.share_id FROM public.documents d
            WHERE d.id=$1 AND d.document_format IN ('text','html','data') AND d.deleted_at IS NULL
            FOR SHARE OF d
         )
         SELECT EXISTS (
             SELECT FROM public.share_effective_access e
             LEFT JOIN public.agents a ON a.id=e.agent_id AND a.deleted_at IS NULL
             WHERE e.share_id=c.share_id AND (e.user_id=$2 OR (a.id IS NOT NULL AND (a.user_id=$2 OR $3)))
         ), ARRAY(SELECT agent_id FROM public.share_effective_access
                  WHERE share_id=c.share_id AND agent_id IS NOT NULL)
         FROM candidate c",
    )
    .bind(document)
    .bind(actor.user.id)
    .bind(global)
    .fetch_optional(&mut **db)
    .await?;
    match row {
        None => Err(ApiError::new(StatusCode::NOT_FOUND, "Document not found.")),
        Some((false, _)) => Err(denied()),
        Some((true, agents)) => Ok(agents),
    }
}

pub(crate) async fn room_documents(
    db: &mut Transaction<'_, Postgres>,
    actor: &Actor,
    room: Uuid,
    agent: i32,
    anchor: Uuid,
    page: i64,
    size: i64,
    unindexed: std::collections::HashMap<Uuid, chrono::DateTime<chrono::Utc>>,
) -> Result<serde_json::Value, ApiError> {
    let global =
        authorize::lock_any(db, actor.user.id, actor.role_id, &["AGENT_MANAGE_ALL"]).await?;
    let references = crate::app::conversation::activity::room_documents_sql();
    let (documents, activity): (Vec<_>, Vec<_>) = unindexed.into_iter().unzip();
    let access = super::live_acl::candidate_rights_subquery();
    let sql = format!(
        "{references}, candidates_for_read AS (
             SELECT d.id,d.document_format,d.owner_agent_id,d.owner_user_id,d.share_id,
                    d.read_only,s.global_access,s.group_access,false AS orphan_process,
                    d.title,d.revision,coalesce(d.updated_at,ref.activity) AS updated_at,
                    ref.source_work_id,ref.id IS NOT NULL AS mentioned
             FROM public.documents d JOIN public.share_configs s ON s.id=d.share_id
              AND s.resource_kind='document' AND s.deleted_at IS NULL
             LEFT JOIN referenced ref ON ref.id=d.id
             WHERE d.document_format NOT IN ('dataset','process') AND d.deleted_at IS NULL
               AND (ref.id IS NOT NULL OR d.metadata->>'conversation_room_id'=$1::uuid::text)
         ), visible AS (
            SELECT candidate.id, 'document://'||candidate.id AS uri,candidate.title AS label,
                   candidate.revision,candidate.updated_at,candidate.source_work_id
            FROM candidates_for_read candidate CROSS JOIN LATERAL ({access}) acl
            WHERE (candidate.mentioned OR $9=ANY(acl.agent_ids))
              AND (acl.human_read OR EXISTS (
                SELECT FROM public.agents a WHERE a.id=ANY(acl.agent_ids)
                  AND a.deleted_at IS NULL AND (a.user_id=$2 OR $7)
              ))
         ), selected AS (
            SELECT * FROM visible ORDER BY updated_at DESC NULLS LAST,id DESC OFFSET $10 LIMIT $11
         )
         SELECT (SELECT count(*) FROM visible),
                coalesce(jsonb_agg(to_jsonb(s) ORDER BY s.updated_at DESC NULLS LAST,s.id DESC),'[]'::jsonb)
         FROM selected s"
    );
    let (total, items): (i64, serde_json::Value) = sqlx::query_as(&sql)
        .bind(room)
        .bind(actor.user.id)
        .bind(None::<i32>)
        .bind(false)
        .bind(true)
        .bind(true)
        .bind(global)
        .bind(anchor)
        .bind(agent)
        .bind((page - 1).saturating_mul(size))
        .bind(size)
        .bind(documents)
        .bind(activity)
        .fetch_one(&mut **db)
        .await?;
    Ok(serde_json::json!({"items":items,"total":total,"page":page,"page_size":size}))
}

/// Showing an existing document grants neither participant any new access.
/// Check the caller's Document account scope independently of the live ACL.
pub(crate) async fn may_display(
    db: &mut Transaction<'_, Postgres>,
    requester: i32,
    role: Option<i32>,
    agent: i32,
    document: Uuid,
    scope: &str,
) -> Result<bool, sqlx::Error> {
    if !authorize::lock_any(
        db,
        requester,
        role,
        &["DOCUMENT_ACCESS", "DOCUMENT_EDIT", "DOCUMENT_ADMIN"],
    )
    .await?
    {
        return Ok(false);
    }
    let rights = super::live_acl::work_read_subquery();
    sqlx::query_scalar(&format!(
        "WITH candidate AS (
            SELECT d.*,s.global_access,s.group_access,false AS orphan_process
            FROM public.documents d JOIN public.share_configs s ON s.id=d.share_id
              AND s.resource_kind='document' AND s.deleted_at IS NULL
            WHERE d.id=$1 AND d.deleted_at IS NULL
              AND d.document_format IN ('text','html','data')
              AND (d.owner_agent_id IS NULL OR d.owner_agent_id=$3 OR $4='all'
                OR ($4='team' AND EXISTS(
                  SELECT FROM public.agent_team_peers m
                  WHERE m.agent_id=$3 AND m.peer_id=d.owner_agent_id FOR SHARE OF m)))
            FOR SHARE OF d,s
         )
         SELECT acl.allowed FROM candidate CROSS JOIN LATERAL ({rights}) acl"
    ))
    .bind(document)
    .bind(requester)
    .bind(agent)
    .bind(scope)
    .fetch_optional(&mut **db)
    .await
    .map(|row| row == Some(true))
}

/// Only call after resolving a reference on an authorized journal message.
/// A historical title is not permission to read even a single block of the body.
#[cfg(target_os = "linux")]
pub(crate) async fn message_document_preview(
    db: &mut Transaction<'_, Postgres>,
    actor: &Actor,
    agent: i32,
    id: Uuid,
    uri: &str,
) -> Result<Option<serde_json::Value>, sqlx::Error> {
    use serde_json::{Value, json};

    let Some((title, deleted)) = sqlx::query_as::<_, (String, bool)>(
        "SELECT title,deleted_at IS NOT NULL FROM public.documents
         WHERE id=$1 AND document_format NOT IN ('process','dataset') FOR SHARE",
    )
    .bind(id)
    .fetch_optional(&mut **db)
    .await?
    else {
        return Ok(None);
    };
    let title = if deleted && title == "Forgotten memory" { String::new() } else { title };
    let mut preview = json!({
        "uri":uri,"deleted":deleted,"kind":"document","title":title,"subtitle":"",
        "description":"","media_type":"text/plain","content":null,"content_format":"none",
        "truncated":false,"image_available":false,"download_available":false,
        "open_mode":"inline","external_url":null,"embed_url":null,"metadata":{},
    });
    if deleted {
        return Ok(Some(preview));
    }
    if !may_display(db, actor.user.id, actor.role_id, agent, id, "all").await? {
        return Ok(None);
    }
    let Some((media, body, metadata)) = sqlx::query_as::<_, (String, Option<String>, Value)>(
        "SELECT media_type,
                CASE WHEN provider_code='native' AND content_type='text'
                       AND octet_length(content)<=8000000 THEN content END,
                jsonb_build_object(
                    'revision',revision,'updated_at',updated_at,'document_format',document_format,
                    'format_version',format_version,'temporal',temporal,
                    'folder',coalesce(metadata->>'document_path',''),
                    'content_profile',CASE WHEN deletion_protected THEN 'rich-text' ELSE 'document' END,
                    'content_profile_version',content_profile_version,
                    'offset_unit',CASE WHEN content_type='binary' THEN 'byte'
                                       WHEN media_type='text/html' THEN 'block' ELSE 'character' END,
                    'node_kind','document')
         FROM public.documents WHERE id=$1 AND deleted_at IS NULL",
    )
    .bind(id)
    .fetch_optional(&mut **db)
    .await?
    else {
        return Ok(None);
    };
    let format = match media.as_str() {
        "text/html" if metadata["content_profile_version"] == 1 => "html",
        "text/html" | "application/xhtml+xml" => "none",
        _ => "markdown",
    };
    if format != "none" && let Some(body) = body
        && let Ok(page) = super::work_files::page(
            &body, &media, metadata["content_profile"].as_str().unwrap_or("document"), 0, 50_000,
        )
        && let Some(content) = page["content"].as_str()
    {
        let visible = if format == "html" {
            super::summary_source::editorial_text(content).unwrap_or_default()
        } else {
            content.to_owned()
        };
        preview["description"] = json!(super::summary_source::collapse(&visible).chars().take(500).collect::<String>());
        preview["truncated"] = json!(!page["next_offset"].is_null());
        preview["content"] = json!(content);
    }
    preview["content_format"] = json!(format);
    preview["media_type"] = json!(media);
    preview["subtitle"] = json!(metadata["updated_at"].as_str().unwrap_or_default());
    preview["metadata"] = metadata;
    Ok(Some(preview))
}

/// A thumbnail is a disclosure of attachment content. Old revisions, caches
/// and mentions in a message cannot replace the current parent ACL or manifest.
#[cfg(target_os = "linux")]
pub(crate) async fn message_html_attachment(
    db: &mut Transaction<'_, Postgres>,
    actor: &Actor,
    agent: i32,
    parent: Uuid,
    file: Uuid,
) -> Result<bool, sqlx::Error> {
    if !may_display(db, actor.user.id, actor.role_id, agent, parent, "all").await? {
        return Ok(false);
    }
    let row = sqlx::query_as::<_, (serde_json::Value, String, i64)>(
        "SELECT d.metadata->'document_attachments',f.media_type,f.size_bytes
         FROM public.documents d
         JOIN public.document_attachments a ON a.document_id=d.id AND a.id=$2 AND a.active
         JOIN public.file_agent_access ar ON ar.file_id=a.id AND ar.agent_id=$3 AND ar.in_document
         JOIN public.file_user_access ur ON ur.file_id=a.id AND ur.user_id=$4 AND ur.in_document
         JOIN public.files f ON f.id=a.id AND f.backend='disk'
            AND f.deleted_at IS NULL AND f.purged_at IS NULL
         WHERE d.id=$1 AND d.provider_code='native' AND d.storage_kind='text'
           AND NOT (d.metadata ?| ARRAY['evidence_validator','source_evidence'])
           AND jsonb_typeof(d.metadata->'document_attachments')='array'
           AND lower(trim(split_part(f.media_type,';',1))) IN ('text/html','application/xhtml+xml')
           AND f.size_bytes BETWEEN 1 AND 67108864
         FOR SHARE OF d,a,f",
    )
    .bind(parent)
    .bind(file)
    .bind(agent)
    .bind(actor.user.id)
    .fetch_optional(&mut **db)
    .await?;
    Ok(row.is_some_and(|(manifest, media, size)| {
        super::attachment_metadata::entries(Some(manifest))
            .any(|item| item.id == file && item.media_type == media && item.size_bytes == size as u64)
    }))
}
