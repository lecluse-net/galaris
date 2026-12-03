//! Read current and retained Document content through one live authority.
//! The Dataset compatibility API is a projection of canonical Data, never of
//! the migration source tables.

use std::sync::LazyLock;

use base64::{Engine as _, engine::general_purpose::STANDARD};
use galaris_database::{Error, PgConnection, PgRow, Row, query, query_scalar};
use galaris_storage::{
    legacy_read::{native_resource_id, read_native_text},
    managed_read,
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::standalone_read_acl::{self as acl, Resource, Rights};

pub use acl::Caller;

pub enum ReadFault {
    Denied,
    AgentMissing,
    SummaryDenied,
    DocumentMissing,
    RevisionMissing,
    DatasetMissing,
    DatasetRevisionMissing,
    ContentMissing,
    ContentChanged,
    Unsupported,
    TooLarge,
}

type Read<T> = Result<Result<T, ReadFault>, Error>;

fn select_document_actor(resource: &Resource, requested: Option<i32>) -> Option<Rights> {
    resource
        .rights
        .iter()
        .copied()
        .find(|rights| rights.read && requested.is_none_or(|agent| rights.agent == Some(agent)))
}

pub async fn document(
    db: &mut PgConnection,
    caller: &Caller<'_>,
    id: &str,
    requested: Option<i32>,
    maximum: usize,
) -> Read<Value> {
    if requested.is_some_and(|id| {
        caller
            .managed_agents
            .is_some_and(|agents| !agents.contains(&id))
    }) {
        return Ok(Err(ReadFault::AgentMissing));
    }
    let only = requested.map(|agent| [agent]);
    let candidates = only
        .as_ref()
        .map(|one| one.as_slice())
        .or(caller.managed_agents);
    let Some(resource) = acl::resource(db, id, caller.user, candidates).await? else {
        return Ok(Err(ReadFault::Denied));
    };
    // ManagedDocumentAccessAssertion admits any legitimate actor of the
    // caller first; a requested Agent still needs its separate Document right.
    let Some(actor) = select_document_actor(&resource, requested) else {
        let visible = if requested.is_some() {
            acl::resource(db, id, caller.user, caller.managed_agents)
                .await?
                .is_some_and(|resource| resource.rights.iter().any(|rights| rights.read))
        } else {
            false
        };
        return Ok(Err(if visible {
            ReadFault::SummaryDenied
        } else {
            ReadFault::Denied
        }));
    };
    if resource.format == "dataset" {
        return Ok(Ok(
            json!({"resource_type": "dataset", "resource_uri": format!("data://{id}")}),
        ));
    }
    let row = query(DOCUMENT.as_str())
        .bind(id)
        .bind(true)
        .fetch_one(&mut *db)
        .await?;
    let content = match body(db, &row, maximum).await? {
        Ok(body) => body,
        Err(fault) => return Ok(Err(fault)),
    };
    let mut details = public_fields(&row, actor)?;
    details["payload"] = payload(
        &content,
        row.try_get("content_type")?,
        row.try_get("media_type")?,
    );
    Ok(Ok(json!({"item": details, "agent_id": actor.agent})))
}

pub async fn summary(
    db: &mut PgConnection,
    caller: &Caller<'_>,
    id: &str,
    requested: Option<i32>,
    maximum: usize,
) -> Read<Value> {
    if requested.is_some_and(|id| {
        caller
            .managed_agents
            .is_some_and(|agents| !agents.contains(&id))
    }) {
        return Ok(Err(ReadFault::AgentMissing));
    }
    let only = requested.map(|agent| [agent]);
    let candidates = only.as_ref().map_or(&[] as &[i32], |one| one.as_slice());
    let Some(resource) = acl::resource(db, id, caller.user, Some(candidates)).await? else {
        return Ok(Err(ReadFault::DocumentMissing));
    };
    let Some(actor) = resource
        .rights
        .iter()
        .copied()
        .find(|granted| granted.agent == requested && granted.read)
    else {
        return Ok(Err(ReadFault::SummaryDenied));
    };
    let row = query(DOCUMENT.as_str())
        .bind(id)
        .bind(false)
        .fetch_one(&mut *db)
        .await?;
    let pointer: &str = row.try_get("summary_resource_id")?;
    let size: i64 = row.try_get("summary_size_bytes")?;
    let provider: &str = row.try_get("summary_provider_code")?;
    let content = if pointer.is_empty() || size == 0 {
        String::new()
    } else {
        if provider != "native" {
            return Ok(Err(ReadFault::Unsupported));
        }
        let inline: Option<String> = row.try_get("summary_content")?;
        match inline {
            Some(body) => body,
            None => match legacy_text(pointer).await? {
                Ok(body) => body,
                Err(fault) => return Ok(Err(fault)),
            },
        }
    };
    if content.len() > maximum {
        return Ok(Err(ReadFault::TooLarge));
    }
    let media: &str = row.try_get("summary_media_type")?;
    let mut details = public_fields(&row, actor)?;
    details["provider_code"] = json!(provider);
    details["content_hash"] = json!(format!("{:x}", Sha256::digest(content.as_bytes())));
    details["size_bytes"] = json!(content.len());
    details["content_type"] = json!("text");
    details["media_type"] = json!(media);
    details["content_profile"] = json!("rich-text");
    details["content_profile_version"] = json!(1);
    details["payload"] = json!({"text": content, "base64": null});
    Ok(Ok(details))
}

pub async fn document_revision(
    db: &mut PgConnection,
    caller: &Caller<'_>,
    id: &str,
    number: i32,
    maximum: usize,
) -> Read<Value> {
    let Some(resource) = acl::resource(db, id, caller.user, caller.managed_agents).await? else {
        return Ok(Err(ReadFault::Denied));
    };
    if select_document_actor(&resource, None).is_none() {
        return Ok(Err(ReadFault::Denied));
    }
    let Some(row) = query(DOCUMENT_REVISION)
        .bind(id)
        .bind(number)
        .fetch_optional(&mut *db)
        .await?
    else {
        return Ok(Err(ReadFault::RevisionMissing));
    };
    let content = match body(db, &row, maximum).await? {
        Ok(body) => body,
        Err(fault) => return Ok(Err(fault)),
    };
    let content_type: &str = row.try_get("content_type")?;
    let text = if content_type == "text" {
        let Ok(value) = std::str::from_utf8(&content) else {
            return Ok(Err(ReadFault::ContentChanged));
        };
        value
    } else {
        ""
    };
    let media_type: &str = row.try_get("media_type")?;
    let created: String = row.try_get("created")?;
    Ok(Ok(json!({
        "revision": number, "task_id": row.try_get::<Option<String>, _>("task_id")?,
        "content_hash": row.try_get::<String, _>("content_hash")?, "content": text,
        "author_agent_id": row.try_get::<Option<i32>, _>("author_agent_id")?,
        "author_user_id": row.try_get::<Option<i32>, _>("author_user_id")?,
        "created_at": timestamp(&created, "Z"), "document_format": resource.format,
        "media_type": media_type, "format_version": row.try_get::<i32, _>("format_version")?,
        "content_profile_version": row.try_get::<Option<i32>, _>("content_profile_version")?,
        "payload": payload(&content, content_type, media_type),
    })))
}

async fn dataset_rights(
    db: &mut PgConnection,
    caller: &Caller<'_>,
    id: &str,
) -> Result<Option<(bool, bool)>, Error> {
    Ok(acl::resource(db, id, caller.user, caller.managed_agents)
        .await?
        .filter(|resource| {
            resource.format == "data" && resource.rights.iter().any(|right| right.read)
        })
        .map(|resource| {
            let write = resource.rights.iter().any(|right| right.write);
            let manage = caller.dataset_admin || resource.rights.iter().any(|right| right.owner);
            (write, manage)
        }))
}

pub async fn dataset(db: &mut PgConnection, caller: &Caller<'_>, id: &str) -> Read<Value> {
    let Some((write, manage)) = dataset_rights(db, caller, id).await? else {
        return Ok(Err(ReadFault::DatasetMissing));
    };
    let row = query(DATASET).bind(id).fetch_one(db).await?;
    let mut projection: Value = row.try_get("projection")?;
    let content: &str = row.try_get("content")?;
    projection["uri"] = json!(format!("data://{id}"));
    projection["size"] = json!(content.len());
    projection["checksum"] = json!(format!("{:x}", Sha256::digest(content.as_bytes())));
    projection["content"] = json!(content);
    projection["can_write"] = json!(write);
    projection["can_manage"] = json!(manage);
    projection["can_delete"] = json!(manage);
    date_fields(&mut projection, &["created_at", "updated_at"], "+00:00");
    Ok(Ok(projection))
}

pub async fn dataset_revision(
    db: &mut PgConnection,
    caller: &Caller<'_>,
    id: &str,
    number: i32,
) -> Read<Value> {
    if dataset_rights(db, caller, id).await?.is_none() {
        return Ok(Err(ReadFault::DatasetMissing));
    }
    let content: Option<Option<String>> = query_scalar(
        "SELECT content FROM public.document_revisions WHERE document_id=$1::text::uuid AND revision=$2",
    ).bind(id).bind(number).fetch_optional(db).await?;
    Ok(content
        .map(|content| json!({"revision": number, "content": content}))
        .ok_or(ReadFault::DatasetRevisionMissing))
}

fn timestamp(value: &str, suffix: &str) -> String {
    format!("{}{suffix}", value.strip_suffix(".000000").unwrap_or(value))
}

fn date_fields(projection: &mut Value, fields: &[&str], suffix: &str) {
    for field in fields {
        if let Some(value) = projection[*field].as_str() {
            projection[*field] = json!(timestamp(value, suffix));
        }
    }
}

pub(super) fn with_public_access(mut value: Value, read: bool, write: bool) -> Value {
    value["access"] = json!({"can_read": read, "can_write": write});
    date_fields(
        &mut value,
        &[
            "created_at",
            "updated_at",
            "valid_from",
            "valid_until",
            "last_accessed_at",
        ],
        "Z",
    );
    value
}

fn public_fields(row: &PgRow, actor: Rights) -> Result<Value, Error> {
    Ok(with_public_access(row.try_get("projection")?, actor.read, actor.write))
}

/// Return the newly created metadata, with the creator's current read flags.
/// A caller assigning to another human gets its creation receipt, not a read
/// grant over the new owner's Document or content.
pub(super) async fn mutation_receipt(
    db: &mut PgConnection,
    id: &str,
    can_access: bool,
) -> Result<Value, Error> {
    let row = query(DOCUMENT.as_str()).bind(id).bind(false).fetch_one(db).await?;
    let mut result = public_fields(&row, Rights {
        agent: None, owner: can_access, read: can_access, write: can_access,
    })?;
    if let Some(fields) = result.as_object_mut() { fields.remove("source_refs"); }
    Ok(result)
}

fn payload(bytes: &[u8], content_type: &str, media_type: &str) -> Value {
    if (content_type == "text" || media_type.starts_with("text/"))
        && let Ok(text) = std::str::from_utf8(bytes)
    {
        return json!({"text": text, "base64": null});
    }
    json!({"text": null, "base64": STANDARD.encode(bytes)})
}

async fn legacy_text(pointer: &str) -> Read<String> {
    let Ok(native) = native_resource_id(pointer) else {
        return Ok(Err(ReadFault::ContentMissing));
    };
    let read = tokio::task::spawn_blocking(move || read_native_text(&native))
        .await
        .map_err(|_| Error::Protocol("Native document storage read did not complete".into()))?;
    Ok(read.map_err(|_| ReadFault::ContentMissing))
}

pub(super) async fn body(db: &mut PgConnection, row: &PgRow, maximum: usize) -> Read<Vec<u8>> {
    if row.try_get::<&str, _>("provider_code")? != "native" {
        return Ok(Err(ReadFault::Unsupported));
    }
    let digest: &str = row.try_get("content_hash")?;
    let content = if let Some(text) = row.try_get::<Option<String>, _>("content")? {
        text.into_bytes()
    } else if let Some(id) = row.try_get::<Option<String>, _>("file_id")? {
        let Some(file) = managed_read::registered(db, &id).await? else {
            return Ok(Err(ReadFault::ContentMissing));
        };
        if file.size > maximum as u64 {
            return Ok(Err(ReadFault::TooLarge));
        }
        if file.expected_sha256() != digest {
            return Ok(Err(ReadFault::ContentChanged));
        }
        match tokio::task::spawn_blocking(move || file.read_bounded(maximum))
            .await
            .map_err(|_| Error::Protocol("Native document file read did not complete".into()))?
        {
            Ok(content) => content,
            Err(_) => return Ok(Err(ReadFault::ContentChanged)),
        }
    } else {
        match legacy_text(row.try_get("resource_id")?).await? {
            Ok(content) => content.into_bytes(),
            Err(fault) => return Ok(Err(fault)),
        }
    };
    if content.len() > maximum {
        return Ok(Err(ReadFault::TooLarge));
    }
    if format!("{:x}", Sha256::digest(&content)) != digest {
        return Ok(Err(ReadFault::ContentChanged));
    }
    Ok(Ok(content))
}

// Metadata shared by detail and paged listing. Both bind the canonical
// Document `d` and its sharing configuration `s`; neither loads content here.
pub(super) const PUBLIC_DOCUMENT_METADATA: &str = r#"
       jsonb_build_object(
          'topic_id',d.topic_id, 'document_id',d.id, 'thumbnail_id',d.thumbnail_id,
          'document_revision',d.revision, 'summary_outdated',d.summary_pending AND d.summary_size_bytes<>0,
          'temporal',d.temporal, 'document_format',d.document_format, 'format_version',d.format_version,
          'content_profile',CASE WHEN d.deletion_protected THEN 'rich-text' ELSE 'document' END,
          'content_profile_version',d.content_profile_version, 'id',d.id, 'revision',d.revision,
          'lock_version',d.lock_version, 'owner_agent_id',d.owner_agent_id, 'owner_user_id',d.owner_user_id,
          'provider_code',d.provider_code, 'title',d.title, 'node_kind','document',
          'content_type',d.content_type, 'media_type',d.media_type, 'filename',d.filename,
          'keywords',d.keywords, 'metadata',d.metadata, 'visibility',d.visibility,
          'global_access',s.global_access, 'read_only',d.read_only,
          'deletion_protected',d.deletion_protected, 'source_managed',false,
          'managed_source_kind',NULL, 'managed_source_ref',NULL, 'content_hash',d.content_hash,
          'file_sha256',NULL, 'file_media_type',NULL, 'file_size_bytes',NULL,
          'primary_url',CASE WHEN d.document_format='data' THEN 'data://' ELSE 'document://' END||d.id::text,
          'size_bytes',d.size_bytes, 'access_count',d.access_count, 'old_at',NULL,'old_reason',NULL
       ) || jsonb_build_object(
          'last_accessed_at',to_char(d.last_accessed_at AT TIME ZONE 'UTC','YYYY-MM-DD"T"HH24:MI:SS.US'),
          'valid_from',to_char(d.valid_from AT TIME ZONE 'UTC','YYYY-MM-DD"T"HH24:MI:SS.US'),
          'valid_until',to_char(d.valid_until AT TIME ZONE 'UTC','YYYY-MM-DD"T"HH24:MI:SS.US'),
          'created_at',to_char(d.created_at AT TIME ZONE 'UTC','YYYY-MM-DD"T"HH24:MI:SS.US'),
          'updated_at',to_char(d.updated_at AT TIME ZONE 'UTC','YYYY-MM-DD"T"HH24:MI:SS.US'),
          'urls',ARRAY(SELECT u.url FROM public.document_urls u WHERE u.document_id=d.id ORDER BY u.url COLLATE "C")
       )"#;

static DOCUMENT: LazyLock<String> = LazyLock::new(|| format!(r#"
SELECT d.provider_code, CASE WHEN $2 THEN d.content END AS content,
       d.resource_id, d.content_hash, d.file_id::text,
       d.content_type, d.media_type, d.summary_provider_code, d.summary_resource_id,
       d.summary_size_bytes, d.summary_media_type, CASE WHEN NOT $2 THEN d.summary_content END AS summary_content,
       {PUBLIC_DOCUMENT_METADATA} || jsonb_build_object(
          'source_refs',ARRAY(SELECT source_ref FROM public.document_sources r WHERE r.document_id=d.id ORDER BY r.created_at,r.id),
          'grants',COALESCE((SELECT jsonb_agg(jsonb_build_object('agent_id',g.agent_id,'can_write',g.can_write) ORDER BY g.id)
            FROM public.share_grants g WHERE g.share_id=d.share_id AND g.agent_id IS NOT NULL),'[]'::jsonb)
       ) AS projection
FROM public.documents d JOIN public.share_configs s ON s.id=d.share_id
WHERE d.id=$1::text::uuid"#));

// Keep only restorable versions. For legacy rows with an unspecified marker
// the original or a Task-produced content change against the immediate
// predecessor was a revision. Dataset history has intentionally different rules.
const DOCUMENT_REVISION: &str = r#"
SELECT r.task_id::text, r.provider_code, r.resource_id, r.content, r.file_id::text, r.content_hash,
       r.content_type, r.media_type, r.content_profile_version, r.format_version,
       r.author_agent_id, r.author_user_id,
       to_char(r.created_at AT TIME ZONE 'UTC','YYYY-MM-DD"T"HH24:MI:SS.US') AS created
FROM public.document_revisions r WHERE r.document_id=$1::text::uuid AND r.revision=$2 AND (
       r.document_content_version IS TRUE OR (r.document_content_version IS NULL AND (
           r.revision=1 OR (r.task_id IS NOT NULL AND r.content_hash <> (
               SELECT prior.content_hash FROM public.document_revisions prior
               WHERE prior.document_id=r.document_id AND prior.revision<r.revision
               ORDER BY prior.revision DESC LIMIT 1
           ))
       ))
)"#;

const DATASET: &str = r#"
SELECT d.content, jsonb_build_object(
    'id',d.id,'title',d.title,'topic_id',d.topic_id,'revision',d.revision,'lock_version',d.lock_version,
    'owner_agent_id',d.owner_agent_id,'owner_user_id',d.owner_user_id,'global_access',s.global_access,
    'group_access',s.group_access,'keywords',d.keywords,'metadata',d.metadata,'read_only',d.read_only,
    'summary_content',d.summary_content,'summary_pending',d.summary_pending,'summary_media_type',d.summary_media_type,
    'created_at',to_char(d.created_at AT TIME ZONE 'UTC','YYYY-MM-DD"T"HH24:MI:SS.US'),
    'updated_at',to_char(d.updated_at AT TIME ZONE 'UTC','YYYY-MM-DD"T"HH24:MI:SS.US')
) AS projection FROM public.documents d
JOIN public.share_configs s ON s.id=d.share_id
WHERE d.id=$1::text::uuid AND d.document_format='data'"#;
