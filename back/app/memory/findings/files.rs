//! Merge the descriptions and provenance of byte-identical files. The content
//! here is editorial text, never the bytes of a referenced file or attachment.
use super::resolution::conflict;
use crate::{
    app::memory::projection::{digest, fingerprint, snapshot_revision, stage_index},
    core::{
        editorial::fragment::{Profile, parse_fragment},
        http::ApiError,
    },
};
use serde_json::{Value, json};
use sqlx::{PgConnection, Postgres, Transaction};
use uuid::Uuid;

const INCOMPATIBLE: &str = "File identities or access scopes changed before merging.";

#[derive(sqlx::FromRow)]
struct Node {
    id: Uuid,
    node_kind: String,
    title: String,
    metadata: Value,
    keywords: sqlx::types::Json<Vec<String>>,
    search_text: String,
    content_hash: String,
    content_type: String,
    media_type: String,
    size_bytes: i64,
    semantic_fingerprint: String,
}

impl Node {
    fn manual(&self, key: &str) -> bool {
        self.metadata[key].as_bool() == Some(true)
    }
    async fn description(&self, db: &mut PgConnection) -> Result<String, ApiError> {
        let (resource,inline):(String,Option<String>)=sqlx::query_as(
            "SELECT resource_id,content FROM public.memory_items WHERE id=$1 AND provider_code='native'"
        ).bind(self.id).fetch_optional(&mut *db).await?.ok_or_else(ApiError::internal)?;
        if let Some(text) = inline {
            return (digest(&text) == self.content_hash)
                .then_some(text)
                .ok_or_else(ApiError::internal);
        }
        #[cfg(target_os = "linux")]
        {
            let resource = Uuid::parse_str(&resource).map_err(|_| ApiError::internal())?;
            let bytes =
                crate::core::storage::read_memory_resource(db, resource, &self.content_hash)
                    .await
                    .map_err(|_| ApiError::internal())?;
            String::from_utf8(bytes).map_err(|_| ApiError::internal())
        }
        #[cfg(not(target_os = "linux"))]
        {
            let _ = resource;
            Err(ApiError::internal())
        }
    }
}

pub(super) async fn merge(
    tx: &mut Transaction<'_, Postgres>,
    keep: Uuid,
    remove: Uuid,
) -> Result<(), ApiError> {
    // Non-Document visibility derives from ownership. The caller has locked
    // both nodes, so new references cannot race the parent-set comparison.
    let mut rows = sqlx::query_as::<_, Node>(
        "SELECT a.id,a.node_kind,a.title,a.metadata,a.keywords,a.search_text,a.content_hash,
                a.content_type,a.media_type,a.size_bytes,a.semantic_fingerprint
         FROM public.memory_items a JOIN public.memory_items b
           ON a.id<>b.id AND a.owner_agent_id=b.owner_agent_id
          AND a.owner_user_id IS NOT DISTINCT FROM b.owner_user_id
          AND a.node_kind=b.node_kind AND a.node_kind<>'document'
          AND a.valid_from IS NOT DISTINCT FROM b.valid_from
          AND a.valid_until IS NOT DISTINCT FROM b.valid_until AND a.file_sha256=b.file_sha256
         WHERE a.id IN ($1,$2) AND b.id IN ($1,$2)
           AND a.deleted_at IS NULL AND b.deleted_at IS NULL
         ORDER BY a.id=$1",
    )
    .bind(keep)
    .bind(remove)
    .fetch_all(&mut **tx)
    .await?;
    let mut head = rows.pop().ok_or_else(|| conflict(INCOMPATIBLE))?;
    let other = rows.pop().ok_or_else(|| conflict(INCOMPATIBLE))?;
    let attachment = head.node_kind == "attachment";
    if attachment {
        let compatible: bool = sqlx::query_scalar(
            "WITH parents AS (
                SELECT document_id,memory_item_id FROM public.document_attachments
                WHERE memory_item_id IN ($1,$2) ORDER BY id FOR UPDATE
             ) SELECT coalesce(bool_and(both_present),false) FROM (
                SELECT count(DISTINCT memory_item_id)=2 AS both_present
                FROM parents GROUP BY document_id
             ) grouped",
        )
        .bind(keep)
        .bind(remove)
        .fetch_one(&mut **tx)
        .await?;
        if !compatible {
            return Err(conflict(INCOMPATIBLE));
        }
        sqlx::query(
            "UPDATE public.document_attachments SET memory_item_id=$1 WHERE memory_item_id=$2",
        )
        .bind(keep)
        .bind(remove)
        .execute(&mut **tx)
        .await?;
    }

    let title = other.manual("catalogue_manual_title") && !head.manual("catalogue_manual_title");
    if title {
        head.title = other.title.clone();
        head.metadata["catalogue_manual_title"] = json!(true);
    }
    let mut appended = None;
    if other.manual("catalogue_manual_content") || (attachment && other.size_bytes != 0) {
        let mut current = head.description(tx).await?;
        let extra = other.description(tx).await?;
        if !current.contains(&extra) {
            current.push_str(&extra);
            head.search_text = parse_fragment(&current, Profile::RichText)
                .and_then(|v| v.visible_text())
                .map_err(|_| ApiError::internal())?;
            head.content_hash = digest(&current);
            head.metadata["catalogue_manual_content"] = json!(true);
            appended = Some(current);
        }
    }
    head.keywords.0.extend(other.keywords.0);
    head.keywords.sort();
    head.keywords.dedup();
    let semantic = fingerprint(
        &head.content_hash,
        &head.title,
        &head.keywords,
        &head.content_type,
        &head.media_type,
        "",
    );
    let urls = locations(tx, keep, remove).await?;
    let mut lines: Vec<&str> = head
        .search_text
        .lines()
        .filter(|s| urls.binary_search_by(|u| u.as_str().cmp(s)).is_err())
        .collect();
    lines.extend(urls.iter().map(String::as_str));
    let search = lines.join("\n");
    let edited = title || appended.is_some();
    sqlx::query(
        "UPDATE public.memory_items a SET title=$3,metadata=$4,keywords=$5,
           content_hash=$6,content=coalesce($7,a.content),
           resource_id=CASE WHEN $7::text IS NULL THEN a.resource_id ELSE gen_random_uuid()::text END,
           size_bytes=coalesce(octet_length($7::text),a.size_bytes),search_text=$8,
           file_media_type=coalesce(a.file_media_type,b.file_media_type),
           file_size_bytes=coalesce(a.file_size_bytes,b.file_size_bytes),
           primary_url=coalesce(a.primary_url,b.primary_url,$9),
           revision=a.revision+$10,semantic_fingerprint=$11,lock_version=a.lock_version+1,updated_at=now()
         FROM public.memory_items b WHERE a.id=$1 AND b.id=$2"
    ).bind(keep).bind(remove).bind(&head.title).bind(&head.metadata).bind(&head.keywords)
        .bind(&head.content_hash).bind(appended).bind(&search).bind(urls.first())
        .bind(i32::from(edited)).bind(&semantic).execute(&mut **tx).await?;
    if edited {
        snapshot_revision(tx, keep, None).await?;
    }
    graph(tx, keep, remove).await?;
    if attachment {
        archive(tx, keep, remove).await?;
    }
    sqlx::query(
        "UPDATE public.memory_items SET deleted_at=now(),updated_at=now(),lock_version=lock_version+1,
           file_sha256=NULL,primary_url=NULL,
           metadata=(CASE WHEN $3 THEN '{}'::jsonb ELSE metadata END)||jsonb_build_object('merged_into',$1::uuid),
           content=CASE WHEN $3 THEN '' ELSE content END,
           resource_id=CASE WHEN $3 THEN 'merged' ELSE resource_id END,
           content_hash=CASE WHEN $3 THEN $4 ELSE content_hash END,
           size_bytes=CASE WHEN $3 THEN 0 ELSE size_bytes END,
           search_text=CASE WHEN $3 THEN '' ELSE search_text END WHERE id=$2"
    ).bind(keep).bind(remove).bind(attachment).bind(digest("")).execute(&mut **tx).await?;
    if semantic != head.semantic_fingerprint
        && !(matches!(head.node_kind.as_str(), "attachment" | "folder") && search.trim().is_empty())
    {
        stage_index(tx, keep, &semantic).await?;
    }
    for sql in [
        "DELETE FROM public.memory_embedding_manifests WHERE item_id=$1",
        "DELETE FROM public.memory_embedding_chunks WHERE item_id=$1",
    ] {
        sqlx::query(sql).bind(remove).execute(&mut **tx).await?;
    }
    Ok(())
}

async fn locations(
    db: &mut PgConnection,
    keep: Uuid,
    remove: Uuid,
) -> Result<Vec<String>, sqlx::Error> {
    // Repoint observations before ON DELETE SET NULL can detach them.
    for sql in [
        "SELECT id FROM public.memory_urls WHERE memory_node_id IN ($1,$2) ORDER BY id FOR UPDATE",
        "UPDATE public.file_catalog_entries e SET memory_url_id=a.id
         FROM public.memory_urls a JOIN public.memory_urls b USING(url)
         WHERE a.memory_node_id=$1 AND b.memory_node_id=$2 AND e.memory_url_id=b.id",
        "DELETE FROM public.memory_urls b USING public.memory_urls a
         WHERE a.memory_node_id=$1 AND b.memory_node_id=$2 AND a.url=b.url",
        "UPDATE public.memory_urls SET memory_node_id=$1 WHERE memory_node_id=$2",
    ] {
        sqlx::query(sql)
            .bind(keep)
            .bind(remove)
            .execute(&mut *db)
            .await?;
    }
    sqlx::query_scalar(
        "SELECT url FROM public.memory_urls WHERE memory_node_id=$1 ORDER BY url COLLATE \"C\"",
    )
    .bind(keep)
    .fetch_all(db)
    .await
}

async fn graph(db: &mut PgConnection, keep: Uuid, remove: Uuid) -> Result<(), sqlx::Error> {
    for sql in [
        "SELECT id FROM public.memory_links WHERE source_item_id IN ($1,$2)
          OR target_item_id IN ($1,$2) ORDER BY id FOR UPDATE",
        "WITH clashes AS (
            SELECT src.id AS original, dst.id AS existing
            FROM public.memory_links src JOIN public.memory_links dst
              ON dst.relation_type=src.relation_type
             AND dst.source_item_id=CASE WHEN src.source_item_id=$2 THEN $1 ELSE src.source_item_id END
             AND dst.target_item_id=CASE WHEN src.target_item_id=$2 THEN $1 ELSE src.target_item_id END
            WHERE (src.source_item_id=$2 OR src.target_item_id=$2) AND src.deleted_at IS NULL
         ), revived AS (
            UPDATE public.memory_links SET deleted_at=NULL,updated_at=now()
            WHERE id IN (SELECT existing FROM clashes) AND deleted_at IS NOT NULL
         )
         UPDATE public.memory_links SET deleted_at=now(),updated_at=now() WHERE deleted_at IS NULL
           AND (id IN (SELECT original FROM clashes)
             OR (source_item_id=$1 AND target_item_id=$2)
             OR (target_item_id=$1 AND source_item_id=$2))",
        "UPDATE public.memory_links SET
           source_item_id=CASE WHEN source_item_id=$2 THEN $1 ELSE source_item_id END,
           target_item_id=CASE WHEN target_item_id=$2 THEN $1 ELSE target_item_id END,updated_at=now()
         WHERE deleted_at IS NULL AND (source_item_id=$2 OR target_item_id=$2)",
        "DELETE FROM public.memory_context_edges b USING public.memory_context_edges a
         WHERE a.item_id=$1 AND b.item_id=$2 AND a.context_node_id=b.context_node_id
           AND a.relation_type=b.relation_type",
        "UPDATE public.memory_context_edges SET item_id=$1 WHERE item_id=$2",
    ]{sqlx::query(sql).bind(keep).bind(remove).execute(&mut *db).await?;}
    Ok(())
}

// The document's eventual erasure must also cover every absorbed description.
async fn archive(db: &mut PgConnection, keep: Uuid, remove: Uuid) -> Result<(), sqlx::Error> {
    let moved = sqlx::query(
        "WITH numbered AS (
           SELECT id,row_number() OVER (ORDER BY revision) AS n
           FROM public.memory_revisions WHERE item_id=$2
         ) UPDATE public.memory_revisions r SET item_id=$1,revision=m.revision+n.n
           FROM numbered n,public.memory_items m WHERE m.id=$1 AND r.id=n.id",
    )
    .bind(keep)
    .bind(remove)
    .execute(&mut *db)
    .await?
    .rows_affected() as i32;
    let extra=sqlx::query(
        "INSERT INTO public.memory_revisions(id,item_id,revision,provider_code,resource_id,content,
            content_hash,content_type,media_type,content_profile_version,filename,title,keywords,metadata)
         SELECT gen_random_uuid(),a.id,a.revision+$3+1,b.provider_code,b.resource_id,b.content,
           b.content_hash,b.content_type,b.media_type,b.content_profile_version,b.metadata->>'memory_filename',
           b.title,b.keywords,b.metadata||jsonb_build_object('merged_into',a.id)
         FROM public.memory_items a,public.memory_items b WHERE a.id=$1 AND b.id=$2
           AND NOT EXISTS(SELECT FROM public.memory_revisions r
              WHERE r.item_id=a.id AND r.revision>a.revision AND r.resource_id=b.resource_id)"
    ).bind(keep).bind(remove).bind(moved).execute(&mut *db).await?.rows_affected() as i32;
    sqlx::query("UPDATE public.memory_items SET revision=revision+$2 WHERE id=$1")
        .bind(keep)
        .bind(moved + extra + 1)
        .execute(&mut *db)
        .await?;
    snapshot_revision(db, keep, None).await
}

#[cfg(test)]
include!("../tests/findings/files/cases.rs");
