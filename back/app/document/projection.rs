//! Transaction-local sources for the graph and thumbnail producers. A worker
//! holds the source locks until the corresponding derived state is durable.

use serde_json::Value;
use sqlx::PgConnection;
use uuid::Uuid;

#[derive(sqlx::FromRow)]
pub(crate) struct Source {
    pub owner_user_id: Option<i32>,
    pub owner_agent_id: Option<i32>,
    pub document_format: String,
    pub metadata: Value,
    pub content: Option<String>,
}

pub(crate) async fn lock_source(
    db: &mut PgConnection,
    id: Uuid,
    agent: i32,
    user: i32,
) -> Result<Option<Source>, sqlx::Error> {
    sqlx::query_as(
        "SELECT owner_agent_id,owner_user_id,metadata,document_format,
                CASE WHEN document_format IN ('text','html') THEN content END AS content
         FROM public.documents WHERE id=$1 AND deleted_at IS NULL
           AND (owner_agent_id=$2 OR owner_user_id=$3) FOR UPDATE",
    )
    .bind(id)
    .bind(agent)
    .bind(user)
    .fetch_optional(db)
    .await
}

pub(crate) async fn lock_projected_source(
    db: &mut PgConnection,
    id: Uuid,
) -> Result<Option<Source>, sqlx::Error> {
    sqlx::query_as(
        "SELECT d.owner_agent_id,d.owner_user_id,d.metadata,d.document_format,
                CASE WHEN d.document_format IN ('text','html') THEN d.content END AS content
         FROM public.documents d JOIN public.memory_items m ON m.id=d.id
         WHERE d.id=$1 AND d.deleted_at IS NULL AND m.node_kind='document'
           AND m.deleted_at IS NULL FOR UPDATE OF d,m",
    )
    .bind(id)
    .fetch_optional(db)
    .await
}

pub(crate) async fn folder_owner(
    db: &mut PgConnection,
    tag: Uuid,
) -> Result<Option<i32>, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT user_id FROM public.document_tags WHERE id=$1 AND deleted_at IS NULL",
    )
    .bind(tag)
    .fetch_optional(db)
    .await
}

pub(crate) async fn owns_folder(
    db: &mut PgConnection,
    node: Uuid,
    user: i32,
) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT EXISTS(SELECT FROM public.document_tags
         WHERE memory_item_id=$1 AND user_id=$2 AND deleted_at IS NULL)",
    )
    .bind(node)
    .bind(user)
    .fetch_one(db)
    .await
}

pub(crate) async fn document_folders(
    db: &mut PgConnection,
    id: Uuid,
) -> Result<Vec<Uuid>, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT t.memory_item_id FROM public.document_tags t
         JOIN public.document_tag_assignments a ON t.id=a.tag_id
         WHERE a.document_id=$1 AND t.deleted_at IS NULL AND t.memory_item_id IS NOT NULL",
    )
    .bind(id)
    .fetch_all(db)
    .await
}

pub(crate) async fn lock_folders(
    db: &mut PgConnection,
    user: i32,
) -> Result<Vec<(Uuid, Option<Uuid>, String, Option<Uuid>, bool)>, sqlx::Error> {
    sqlx::query("SELECT pg_advisory_xact_lock(1195656263,$1)")
        .bind(user)
        .execute(&mut *db)
        .await?;
    sqlx::query_as(
        "SELECT id,parent_id,name,memory_item_id,deleted_at IS NOT NULL FROM public.document_tags
         WHERE user_id=$1 ORDER BY id FOR UPDATE",
    )
    .bind(user)
    .fetch_all(db)
    .await
}

pub(crate) async fn bind_folders(
    db: &mut PgConnection,
    user: i32,
    pairs: &[(Uuid, Uuid)],
) -> Result<(), sqlx::Error> {
    if pairs.is_empty() {
        return Ok(());
    }
    let (tags, nodes): (Vec<_>, Vec<_>) = pairs.iter().copied().unzip();
    sqlx::query(
        "UPDATE public.document_tags t SET memory_item_id=b.node
         FROM unnest($2::uuid[],$3::uuid[]) b(tag,node)
         WHERE t.id=b.tag AND t.user_id=$1 AND t.deleted_at IS NULL
           AND t.memory_item_id IS DISTINCT FROM b.node",
    )
    .bind(user)
    .bind(tags)
    .bind(nodes)
    .execute(db)
    .await?;
    Ok(())
}

pub(crate) async fn lock_attachments(
    db: &mut PgConnection,
    ids: &[Uuid],
) -> Result<Vec<(Uuid, Uuid, Option<Uuid>, bool)>, sqlx::Error> {
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    sqlx::query_as(
        "SELECT id,document_id,memory_item_id,active FROM public.document_attachments
         WHERE id=ANY($1) ORDER BY id FOR UPDATE",
    )
    .bind(ids)
    .fetch_all(db)
    .await
}

/// Reconcile a complete, deduplicated manifest under the document lock.
/// A conflicting insertion must abort the caller's transaction. Retained
/// attachments keep their historical identity even after leaving the manifest.
pub(crate) async fn save_attachments(
    db: &mut PgConnection,
    document: Uuid,
    bindings: &[(Uuid, Uuid, bool)],
) -> Result<bool, sqlx::Error> {
    let mut ids = Vec::with_capacity(bindings.len());
    let mut nodes = Vec::with_capacity(bindings.len());
    let mut active = Vec::with_capacity(bindings.len());
    for &(id, node, current) in bindings {
        ids.push(id);
        nodes.push(node);
        active.push(current);
    }
    sqlx::query_scalar(
        "WITH requested AS MATERIALIZED (
            SELECT * FROM unnest($2::uuid[],$3::uuid[],$4::boolean[]) b(id,node,active)
         ), changes AS MATERIALIZED (
            SELECT b.* FROM requested b
            WHERE NOT EXISTS (SELECT FROM public.document_attachments a
                WHERE a.id=b.id AND a.document_id=$1
                  AND a.memory_item_id=b.node AND a.active=b.active)
         ), applied AS (
            INSERT INTO public.document_attachments AS a(id,document_id,memory_item_id,active)
            SELECT id,$1,node,active FROM changes ORDER BY id
            ON CONFLICT(id) DO UPDATE SET memory_item_id=excluded.memory_item_id,active=excluded.active
            WHERE a.document_id=excluded.document_id RETURNING id
         ), retired AS (
            UPDATE public.document_attachments SET active=false
            WHERE document_id=$1 AND active AND NOT (id=ANY($2))
         )
         SELECT (SELECT count(*) FROM applied)=(SELECT count(*) FROM changes)",
    )
    .bind(document)
    .bind(ids)
    .bind(nodes)
    .bind(active)
    .fetch_one(db)
    .await
}

pub(crate) async fn thumbnail_source(
    db: &mut PgConnection,
    id: Uuid,
    revision: Option<i64>,
    version: Option<i64>,
    agent: i32,
    user: i32,
    publishing: bool,
) -> Result<Option<(String, Option<Uuid>)>, sqlx::Error> {
    let lock = if publishing { "FOR UPDATE" } else { "" };
    sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT content_hash,thumbnail_id FROM public.documents WHERE id=$1
         AND document_format IN ('text','html') AND deleted_at IS NULL AND revision=$2::bigint
         AND lock_version=$3::bigint AND (owner_agent_id=$4 OR owner_user_id=$5) {lock}"
    )))
    .bind(id)
    .bind(revision)
    .bind(version)
    .bind(agent)
    .bind(user)
    .fetch_optional(db)
    .await
}

pub(crate) async fn set_thumbnail(
    db: &mut PgConnection,
    id: Uuid,
    key: Uuid,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "UPDATE public.documents SET thumbnail_id=$2
         WHERE id=$1 AND thumbnail_id IS DISTINCT FROM $2",
    )
    .bind(id)
    .bind(key)
    .execute(db)
    .await?;
    Ok(())
}

pub(crate) async fn lock_thumbnail(
    db: &mut PgConnection,
    id: Uuid,
) -> Result<Option<Uuid>, sqlx::Error> {
    Ok(
        sqlx::query_scalar("SELECT thumbnail_id FROM public.documents WHERE id=$1 FOR SHARE")
            .bind(id)
            .fetch_optional(db)
            .await?
            .flatten(),
    )
}

pub(crate) async fn lock_thumbnail_attachment(
    db: &mut PgConnection,
    id: Uuid,
    parent: Uuid,
    node: Uuid,
    agent: i32,
    user: i32,
    hash: Option<&str>,
) -> Result<bool, sqlx::Error> {
    Ok(sqlx::query(
        "SELECT a.id FROM public.document_attachments a
         JOIN public.documents d ON d.id=a.document_id JOIN public.files f ON f.id=a.id
         WHERE a.id=$1 AND a.document_id=$2 AND a.memory_item_id=$3 AND a.active
           AND d.deleted_at IS NULL AND (d.owner_agent_id=$4 OR d.owner_user_id=$5)
           AND f.sha256=$6 AND f.deleted_at IS NULL AND f.purged_at IS NULL FOR SHARE",
    )
    .bind(id)
    .bind(parent)
    .bind(node)
    .bind(agent)
    .bind(user)
    .bind(hash)
    .fetch_optional(db)
    .await?
    .is_some())
}
