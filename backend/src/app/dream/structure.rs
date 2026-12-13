//! Reconcile the current locked structure, never the caller's stale projection.
mod references;

use crate::{
    app::{document, memory},
    core::http::ApiError,
};
use axum::http::StatusCode;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use sqlx::{FromRow, PgConnection, types::Json};
use std::collections::{BTreeMap, BTreeSet};
use uuid::Uuid;

type Edges = Vec<(Uuid, &'static str)>;

async fn edges(db: &mut PgConnection, source: Uuid, desired: Edges) -> Result<(), sqlx::Error> {
    let (targets, relations): (Vec<_>, Vec<_>) = desired.into_iter().unzip();
    sqlx::query(include_str!("structure/edges.sql"))
        .bind(source)
        .bind(targets)
        .bind(relations)
        .execute(db)
        .await?;
    Ok(())
}

#[derive(FromRow)]
struct IndexSource {
    title: String,
    keywords: Json<Vec<String>>,
    content_hash: String,
    content_type: String,
    media_type: String,
    semantic_fingerprint: String,
    has_text: bool,
}

pub(super) async fn refresh_index(db: &mut PgConnection, id: Uuid) -> Result<(), sqlx::Error> {
    let row: IndexSource = sqlx::query_as(
        "SELECT title,keywords,content_hash,content_type,media_type,semantic_fingerprint,
        btrim(search_text)<>'' AS has_text FROM public.memory_items WHERE id=$1 FOR UPDATE",
    )
    .bind(id)
    .fetch_one(&mut *db)
    .await?;
    let hash = memory::semantic_fingerprint(
        &row.content_hash,
        &row.title,
        &row.keywords.0,
        &row.content_type,
        &row.media_type,
        "",
    );
    if hash != row.semantic_fingerprint {
        sqlx::query("UPDATE public.memory_items SET semantic_fingerprint=$2,updated_at=clock_timestamp() WHERE id=$1")
            .bind(id).bind(&hash).execute(&mut *db).await?;
        if row.has_text {
            memory::stage_index(db, id, &hash).await?;
        }
    }
    Ok(())
}

async fn companion(
    db: &mut PgConnection,
    kind: &str,
    id: Uuid,
    title: &str,
    agent: Option<i32>,
    user: Option<i32>,
) -> Result<Uuid, sqlx::Error> {
    sqlx::query_scalar(include_str!("structure/node.sql"))
        .bind(kind)
        .bind(agent)
        .bind(user)
        .bind(title)
        .bind(if kind == "folder" {
            json!({"folder_id":id})
        } else {
            json!({})
        })
        .bind(id.to_string())
        .fetch_one(db)
        .await
}

async fn folders(
    db: &mut PgConnection,
    user: i32,
    id: Uuid,
    by_tag: bool,
) -> Result<u64, ApiError> {
    sqlx::query("SELECT pg_advisory_xact_lock(1195656263,$1)")
        .bind(user)
        .execute(&mut *db)
        .await?;
    let tags: Vec<(Uuid, Option<Uuid>, String, Option<Uuid>, bool)> = sqlx::query_as(
        "SELECT id,parent_id,name,memory_item_id,deleted_at IS NOT NULL FROM public.document_tags
         WHERE user_id=$1 ORDER BY id FOR UPDATE",
    )
    .bind(user)
    .fetch_all(&mut *db)
    .await?;
    if !tags
        .iter()
        .any(|t| !t.4 && if by_tag { t.0 == id } else { t.3 == Some(id) })
    {
        return Ok(0);
    }
    let mut tree = BTreeMap::new();
    let mut desired = BTreeMap::new();
    for (tag, parent, title, previous, retired) in tags {
        if retired {
            if let Some(node) = previous {
                edges(db, node, Vec::new()).await?;
                sqlx::query(
                    "UPDATE public.memory_items SET deleted_at=clock_timestamp()
                    WHERE id=$1 AND node_kind='folder' AND owner_user_id=$2 AND deleted_at IS NULL",
                )
                .bind(node)
                .bind(user)
                .execute(&mut *db)
                .await?;
            }
            continue;
        }
        let node = companion(db, "folder", tag, &title, None, Some(user)).await?;
        refresh_index(db, node).await?;
        if previous != Some(node) {
            sqlx::query("UPDATE public.document_tags SET memory_item_id=$2 WHERE id=$1")
                .bind(tag)
                .bind(node)
                .execute(&mut *db)
                .await?;
        }
        tree.insert(tag, (parent, node));
        desired.insert(tag, Edges::new());
    }
    for (&tag, &(parent, node)) in &tree {
        let mut cursor = parent;
        let mut visited = BTreeSet::from([tag]);
        while let Some(ancestor) = cursor {
            if !visited.insert(ancestor) {
                break;
            }
            let Some(&(next, _)) = tree.get(&ancestor) else {
                break;
            };
            cursor = next;
        }
        if cursor.is_none()
            && let Some(children) = parent.and_then(|key| desired.get_mut(&key))
        {
            children.push((node, "parent_of"));
        }
    }
    for (tag, children) in desired {
        edges(db, tree[&tag].1, children).await?;
    }
    let ids = tree.keys().copied().collect::<Vec<_>>();
    document::reconcile_folder_placements(db, user, &ids).await?;
    Ok(1)
}

#[derive(FromRow)]
struct Source {
    owner_user_id: Option<i32>,
    owner_agent_id: Option<i32>,
    document_format: String,
    metadata: Value,
    content: Option<String>,
}

fn conflict() -> ApiError {
    ApiError::new(StatusCode::CONFLICT, "Attachment source changed")
}

async fn attachment(
    db: &mut PgConnection,
    document: Uuid,
    source: &Source,
    entry: document::AttachmentEntry,
    active: bool,
) -> Result<Uuid, ApiError> {
    let previous: Option<(Uuid, Option<Uuid>)> = sqlx::query_as(
        "SELECT document_id,memory_item_id FROM public.document_attachments WHERE id=$1 FOR UPDATE",
    )
    .bind(entry.id)
    .fetch_optional(&mut *db)
    .await?;
    if previous.is_some_and(|(owner, _)| owner != document) {
        return Err(conflict());
    }
    let present:Option<Uuid>=sqlx::query_scalar(
        "SELECT id FROM public.memory_items WHERE id=$1 AND node_kind='attachment' AND deleted_at IS NULL FOR UPDATE")
        .bind(previous.and_then(|t|t.1)).fetch_optional(&mut *db).await?;
    let node = if let Some(existing) = present {
        existing
    } else {
        companion(
            db,
            "attachment",
            entry.id,
            &entry.name,
            source.owner_agent_id,
            source.owner_user_id,
        )
        .await?
    };
    let hash:Option<String>=sqlx::query_scalar(
        "UPDATE public.memory_items SET owner_agent_id=$2,owner_user_id=$3,
         title=CASE WHEN managed_source_ref=$4 THEN $5 ELSE title END,
         file_media_type=CASE WHEN managed_source_ref=$4 THEN $6 ELSE file_media_type END,
         file_size_bytes=CASE WHEN managed_source_ref=$4 THEN $7 ELSE file_size_bytes END,
         metadata=metadata-'resource_media_type'-'resource_size_bytes',
         file_sha256=coalesce(file_sha256,(SELECT sha256 FROM public.files WHERE id=$8 AND deleted_at IS NULL))
         WHERE id=$1 RETURNING file_sha256")
        .bind(node).bind(source.owner_agent_id).bind(source.owner_user_id).bind(entry.id.to_string())
        .bind(entry.name).bind(entry.media_type).bind(i64::try_from(entry.size_bytes).map_err(|_|conflict())?)
        .bind(entry.id).fetch_one(&mut *db).await?;
    if hash.is_none() {
        return Err(conflict());
    }
    let affected = sqlx::query(
        "INSERT INTO public.document_attachments AS a(id,document_id,memory_item_id,active)
        VALUES($1,$2,$3,$4) ON CONFLICT(id) DO UPDATE SET memory_item_id=excluded.memory_item_id,
        active=excluded.active WHERE a.document_id=excluded.document_id",
    )
    .bind(entry.id)
    .bind(document)
    .bind(node)
    .bind(active)
    .execute(&mut *db)
    .await?;
    if affected.rows_affected() != 1 {
        return Err(conflict());
    }
    sqlx::query(
        "INSERT INTO public.memory_urls(id,memory_node_id,url) VALUES(gen_random_uuid(),$1,$2)
        ON CONFLICT(memory_node_id,url) DO NOTHING",
    )
    .bind(node)
    .bind(format!("document://{document}/attachments/{}", entry.id))
    .execute(&mut *db)
    .await?;
    refresh_index(db, node).await?;
    Ok(node)
}

async fn document(db: &mut PgConnection, id: Uuid, user: i32, agent: i32) -> Result<u64, ApiError> {
    let source: Source = sqlx::query_as(
        "SELECT owner_agent_id,owner_user_id,metadata,document_format,content FROM public.documents
        WHERE id=$1 AND deleted_at IS NULL AND (owner_agent_id=$2 OR owner_user_id=$3) FOR UPDATE",
    )
    .bind(id)
    .bind(agent)
    .bind(user)
    .fetch_optional(&mut *db)
    .await?
    .ok_or_else(conflict)?;
    reconcile_document(db, id, source).await
}

/// System maintenance resolves only the current source, never replayed content.
pub(super) async fn scheduled(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    kind: &str,
    id: Uuid,
) -> Result<u64, ApiError> {
    crate::core::user::lock_account_sharing(tx).await?;
    if kind == "folder" {
        let user: Option<i32> = sqlx::query_scalar(
            "SELECT user_id FROM public.document_tags
            WHERE id=$1 AND deleted_at IS NULL",
        )
        .bind(id)
        .fetch_optional(&mut **tx)
        .await?;
        return match user {
            Some(user) => folders(tx, user, id, true).await,
            None => Ok(0),
        };
    }
    let source: Option<Source> = sqlx::query_as(
        "SELECT d.owner_agent_id,d.owner_user_id,d.metadata,d.document_format,d.content
         FROM public.documents d JOIN public.memory_items m ON m.id=d.id
         WHERE d.id=$1 AND d.deleted_at IS NULL AND m.node_kind='document'
           AND m.deleted_at IS NULL FOR UPDATE OF d,m",
    )
    .bind(id)
    .fetch_optional(&mut **tx)
    .await?;
    match source {
        Some(source) => reconcile_document(tx, id, source).await,
        None => Ok(0),
    }
}

async fn reconcile_document(
    db: &mut PgConnection,
    id: Uuid,
    source: Source,
) -> Result<u64, ApiError> {
    let digest = Sha256::digest(format!("document:{id}"));
    let key = i64::from_be_bytes(digest[..8].try_into().expect("SHA256 prefix"));
    sqlx::query("SELECT pg_advisory_xact_lock($1)")
        .bind(key)
        .execute(&mut *db)
        .await?;
    let mut desired = Edges::new();
    let mut active = Vec::new();
    let mut seen = BTreeSet::new();
    for (name, current) in [
        ("document_attachments", true),
        ("retained_document_attachments", false),
    ] {
        if source.metadata[name].is_null() {
            continue;
        }
        let entries = source.metadata[name].as_array().ok_or_else(conflict)?;
        for raw in entries {
            let entry: document::AttachmentEntry =
                serde_json::from_value(raw.clone()).map_err(|_| conflict())?;
            if !seen.insert(entry.id) {
                continue;
            }
            if current {
                active.push(entry.id);
            }
            let node = attachment(db, id, &source, entry, current).await?;
            if current {
                desired.push((node, "has_attachment"));
            }
        }
    }
    sqlx::query(
        "UPDATE public.document_attachments SET active=false
        WHERE document_id=$1 AND active AND NOT(id=ANY($2::uuid[]))",
    )
    .bind(id)
    .bind(active)
    .execute(&mut *db)
    .await?;
    sqlx::query("WITH targets AS (
        SELECT memory_item_id, array_agg('document://'||document_id||'/attachments/'||id ORDER BY id)
            FILTER (WHERE active) AS urls FROM public.document_attachments
        WHERE document_id=$1 GROUP BY memory_item_id)
        UPDATE public.memory_items m SET primary_url=t.urls[1] FROM targets t
        WHERE m.id=t.memory_item_id AND m.deleted_at IS NULL AND NOT coalesce(m.primary_url=ANY(t.urls),false)")
        .bind(id).execute(&mut *db).await?;
    if matches!(source.document_format.as_str(), "text" | "html") {
        let refs = references::collect(source.content.as_deref().ok_or_else(conflict)?)?;
        let (docs, attachments): (Vec<_>, Vec<_>) = refs.into_iter().unzip();
        let resolved:Vec<(Uuid,bool)>=sqlx::query_as(
            "SELECT coalesce(a.memory_item_id,d.id), r.attachment IS NOT NULL
             FROM unnest($1::uuid[],$2::uuid[]) r(document,attachment)
             JOIN public.memory_items d ON d.id=r.document AND d.node_kind='document' AND d.deleted_at IS NULL
             LEFT JOIN public.document_attachments a ON a.id=r.attachment AND a.document_id=d.id AND a.active
             WHERE r.attachment IS NULL OR a.memory_item_id IS NOT NULL")
            .bind(docs).bind(attachments).fetch_all(&mut *db).await?;
        desired.extend(resolved.into_iter().map(|(target, attached)| {
            (
                target,
                if attached {
                    "uses_attachment"
                } else {
                    "references"
                },
            )
        }));
    }
    let folders:Vec<Uuid>=sqlx::query_scalar("SELECT t.memory_item_id FROM public.document_tags t JOIN public.document_tag_assignments a ON t.id=a.tag_id
        WHERE a.document_id=$1 AND t.deleted_at IS NULL AND t.memory_item_id IS NOT NULL")
        .bind(id).fetch_all(&mut *db).await?;
    desired.extend(folders.into_iter().map(|folder| (folder, "in_folder")));
    edges(db, id, desired).await?;
    Ok(1)
}

pub(super) async fn reconcile(
    db: &mut PgConnection,
    id: Uuid,
    user: i32,
    agent: i32,
    kind: &str,
) -> Result<u64, ApiError> {
    if kind == "folder" {
        folders(db, user, id, false).await
    } else {
        document(db, id, user, agent).await
    }
}
