//! Memory side of folder and attachment reconciliation. The caller locks the
//! canonical sources and keeps this transaction open through link publication.
use std::collections::{BTreeMap, BTreeSet};

use sqlx::PgConnection;
use uuid::Uuid;

use super::projection::{digest, fingerprint, stage_indexes};

const BATCH: usize = 250;

/// Resolve the existing attachment pointers before creating missing companions.
pub(crate) async fn lock_attachment_nodes(
    db: &mut PgConnection,
    ids: &[Uuid],
) -> Result<BTreeSet<Uuid>, sqlx::Error> {
    if ids.is_empty() {
        return Ok(BTreeSet::new());
    }
    let rows = sqlx::query_scalar(
        "SELECT id FROM public.memory_items
         WHERE id=ANY($1) AND node_kind='attachment' AND deleted_at IS NULL
         ORDER BY id FOR UPDATE",
    )
    .bind(ids)
    .fetch_all(db)
    .await?;
    Ok(rows.into_iter().collect())
}

pub(crate) async fn retire_folder_nodes(
    db: &mut PgConnection,
    user: i32,
    ids: &[Uuid],
) -> Result<(), sqlx::Error> {
    if !ids.is_empty() {
        sqlx::query(
            "UPDATE public.memory_items SET deleted_at=clock_timestamp()
             WHERE id=ANY($1) AND node_kind='folder' AND owner_user_id=$2 AND deleted_at IS NULL",
        )
        .bind(ids)
        .bind(user)
        .execute(db)
        .await?;
    }
    Ok(())
}

/// Return every companion, including unchanged ones, without rewriting acquired
/// text, manual links, revisions or file metadata.
pub(crate) async fn companions(
    db: &mut PgConnection,
    kind: &str,
    agent: Option<i32>,
    user: Option<i32>,
    subjects: &[(Uuid, &str)],
) -> Result<BTreeMap<Uuid, Uuid>, sqlx::Error> {
    if !matches!(kind, "attachment" | "folder") {
        return Err(sqlx::Error::Protocol(
            "Invalid Memory companion kind".into(),
        ));
    }
    let mut resolved = BTreeMap::new();
    for batch in subjects.chunks(BATCH) {
        let (sources, titles): (Vec<_>, Vec<_>) = batch.iter().copied().unzip();
        let rows = sqlx::query_as::<_, (Uuid, Uuid)>(include_str!("companions.sql"))
            .bind(kind)
            .bind(agent)
            .bind(user)
            .bind(sources)
            .bind(titles)
            .bind(digest(""))
            .fetch_all(&mut *db)
            .await?;
        // A conflicting unmanaged or wrong-kind node cannot be adopted.
        if rows.len() != batch.len() {
            return Err(sqlx::Error::RowNotFound);
        }
        resolved.extend(rows);
    }
    Ok(resolved)
}

#[derive(sqlx::FromRow)]
struct IndexSource {
    id: Uuid,
    title: String,
    #[sqlx(json)]
    keywords: Vec<String>,
    content_hash: String,
    content_type: String,
    media_type: String,
    semantic_fingerprint: String,
    has_text: bool,
}

/// Several attachment references can share one node. Lock and refresh each
/// node once, after its source-owned fields have reached their final values.
pub(crate) async fn refresh_indexes(
    db: &mut PgConnection,
    ids: &[Uuid],
) -> Result<(), sqlx::Error> {
    let mut ids = ids.to_vec();
    ids.sort_unstable();
    ids.dedup();
    for batch in ids.chunks(BATCH) {
        let sources = sqlx::query_as::<_, IndexSource>(
            "SELECT id,title,keywords,content_hash,content_type,media_type,semantic_fingerprint,
                    btrim(search_text)<>'' AS has_text
             FROM public.memory_items WHERE id=ANY($1) AND node_kind IN ('folder','attachment')
             ORDER BY id FOR UPDATE",
        )
        .bind(batch)
        .fetch_all(&mut *db)
        .await?;
        if sources.len() != batch.len() {
            return Err(sqlx::Error::RowNotFound);
        }
        let mut changed = Vec::new();
        let mut hashes = Vec::new();
        let mut queued = Vec::new();
        for row in sources {
            let hash = fingerprint(
                &row.content_hash,
                &row.title,
                &row.keywords,
                &row.content_type,
                &row.media_type,
                "",
            );
            if hash != row.semantic_fingerprint {
                if row.has_text {
                    queued.push((row.id, hash.clone()));
                }
                changed.push(row.id);
                hashes.push(hash);
            }
        }
        if !changed.is_empty() {
            sqlx::query(
                "UPDATE public.memory_items m
                 SET semantic_fingerprint=r.hash,updated_at=clock_timestamp()
                 FROM unnest($1::uuid[],$2::text[]) r(id,hash) WHERE m.id=r.id",
            )
            .bind(changed)
            .bind(hashes)
            .execute(&mut *db)
            .await?;
            stage_indexes(db, &queued).await?;
        }
    }
    Ok(())
}

/// A file may reference a shared companion. Only its canonical source can
/// rename it. A missing checksum is filled by the first manifest entry, as
/// in single-item reconciliation. The caller rolls back on a missing file.
pub(crate) async fn project_attachment_nodes(
    db: &mut PgConnection,
    document: Uuid,
    agent: Option<i32>,
    user: Option<i32>,
    attachments: &[(Uuid, Uuid, &str, &str, i64)],
) -> Result<bool, sqlx::Error> {
    for batch in attachments.chunks(BATCH) {
        let mut files = Vec::with_capacity(batch.len());
        let mut nodes = Vec::with_capacity(batch.len());
        let mut names = Vec::with_capacity(batch.len());
        let mut media = Vec::with_capacity(batch.len());
        let mut sizes = Vec::with_capacity(batch.len());
        for &(file, node, name, mime, size) in batch {
            files.push(file);
            nodes.push(node);
            names.push(name);
            media.push(mime);
            sizes.push(size);
        }
        let valid: bool = sqlx::query_scalar(
            "WITH entries AS MATERIALIZED (
                 SELECT * FROM unnest($1::uuid[],$2::uuid[],$3::text[],$4::text[],$5::bigint[])
                 WITH ORDINALITY AS e(file,node,name,mime,bytes,position)
             ), first_file AS (
                 SELECT DISTINCT ON (node) node,file FROM entries ORDER BY node,position
             ), desired AS MATERIALIZED (
                 SELECT m.id,coalesce(e.name,m.title) AS title,
                     coalesce(e.mime,m.file_media_type) AS mime,
                     coalesce(e.bytes,m.file_size_bytes) AS bytes,
                     m.metadata-'resource_media_type'-'resource_size_bytes' AS metadata,
                     coalesce(m.file_sha256,f.sha256) AS sha256
                 FROM first_file a JOIN public.memory_items m ON m.id=a.node
                 LEFT JOIN public.files f ON f.id=a.file AND f.deleted_at IS NULL
                 LEFT JOIN entries e ON e.node=m.id AND m.managed_source_ref=e.file::text
                 WHERE m.node_kind='attachment' AND m.deleted_at IS NULL
             ), changed AS (
                 UPDATE public.memory_items m
                 SET owner_agent_id=$6,owner_user_id=$7,title=d.title,
                     file_media_type=d.mime,file_size_bytes=d.bytes,metadata=d.metadata,file_sha256=d.sha256
                 FROM desired d WHERE m.id=d.id AND
                   (m.owner_agent_id,m.owner_user_id,m.title,m.file_media_type,m.file_size_bytes,m.metadata,m.file_sha256)
                   IS DISTINCT FROM ($6,$7,d.title,d.mime,d.bytes,d.metadata,d.sha256)
             ), urls AS (
                 INSERT INTO public.memory_urls(id,memory_node_id,url)
                 SELECT gen_random_uuid(),node,'document://'||$8::uuid||'/attachments/'||file FROM entries
                 ON CONFLICT(memory_node_id,url) DO NOTHING
             )
             SELECT (SELECT count(*) FROM desired WHERE sha256 IS NOT NULL)=(SELECT count(*) FROM first_file)",
        )
        .bind(files)
        .bind(nodes)
        .bind(names)
        .bind(media)
        .bind(sizes)
        .bind(agent)
        .bind(user)
        .bind(document)
        .fetch_one(&mut *db)
        .await?;
        if !valid {
            return Ok(false);
        }
    }
    // Include old bindings too. A removed attachment can lose its last URL.
    sqlx::query(
        "WITH targets AS (
             SELECT memory_item_id,array_agg('document://'||document_id||'/attachments/'||id ORDER BY id)
                 FILTER (WHERE active) AS urls FROM public.document_attachments
             WHERE document_id=$1 GROUP BY memory_item_id)
         UPDATE public.memory_items m SET primary_url=t.urls[1] FROM targets t
         WHERE m.id=t.memory_item_id AND m.deleted_at IS NULL
           AND m.primary_url IS DISTINCT FROM t.urls[1]
           AND NOT coalesce(m.primary_url=ANY(t.urls),false)",
    )
    .bind(document)
    .execute(db)
    .await?;
    Ok(true)
}

pub(crate) async fn reconcile_structure_links(
    db: &mut PgConnection,
    sources: &[Uuid],
    edges: &[(Uuid, Uuid, &str)],
) -> Result<(), sqlx::Error> {
    if sources.is_empty() {
        return Ok(());
    }
    let mut ids = Vec::with_capacity(edges.len());
    let mut targets = Vec::with_capacity(edges.len());
    let mut relations = Vec::with_capacity(edges.len());
    for &(source, target, relation) in edges {
        ids.push(source);
        targets.push(target);
        relations.push(relation);
    }
    sqlx::query(
        "WITH desired AS MATERIALIZED (
             SELECT DISTINCT source,target,relation FROM unnest($2::uuid[],$3::uuid[],$4::text[])
                 AS links(source,target,relation) WHERE target<>source AND source=ANY($1::uuid[])
         ), retired AS (
             UPDATE public.memory_links edge SET deleted_at=clock_timestamp(),updated_at=clock_timestamp()
             WHERE source_item_id=ANY($1) AND projection_key='memory.document_structure' AND deleted_at IS NULL
               AND relation_type IN ('references','has_attachment','uses_attachment','in_folder','parent_of')
               AND NOT EXISTS (SELECT FROM desired WHERE source=edge.source_item_id
                     AND target=edge.target_item_id AND relation=edge.relation_type)
         )
         INSERT INTO public.memory_links AS edge(id,source_item_id,target_item_id,relation_type,
             projection_key,projection_version,metadata)
         SELECT gen_random_uuid(),source,target,relation,'memory.document_structure',1,'{\"source\":\"document_structure\"}'
         FROM desired ORDER BY source,target,relation
         ON CONFLICT(source_item_id,target_item_id,relation_type) DO UPDATE
             SET deleted_at=NULL,deleted_by=NULL,updated_at=clock_timestamp()
             WHERE edge.projection_key='memory.document_structure' AND edge.deleted_at IS NOT NULL",
    )
    .bind(sources)
    .bind(ids)
    .bind(targets)
    .bind(relations)
    .execute(db)
    .await?;
    Ok(())
}

pub(crate) async fn document_reference_targets(
    db: &mut PgConnection,
    references: &BTreeSet<(Uuid, Option<Uuid>)>,
) -> Result<Vec<(Uuid, bool)>, sqlx::Error> {
    if references.is_empty() {
        return Ok(Vec::new());
    }
    let (docs, attachments): (Vec<_>, Vec<_>) = references.iter().copied().unzip();
    sqlx::query_as(
        "SELECT coalesce(a.memory_item_id,d.id),r.attachment IS NOT NULL
         FROM unnest($1::uuid[],$2::uuid[]) r(document,attachment)
         JOIN public.memory_items d ON d.id=r.document AND d.node_kind='document' AND d.deleted_at IS NULL
         LEFT JOIN public.document_attachments a ON a.id=r.attachment AND a.document_id=d.id AND a.active
         WHERE r.attachment IS NULL OR a.memory_item_id IS NOT NULL",
    )
    .bind(docs)
    .bind(attachments)
    .fetch_all(db)
    .await
}

#[cfg(test)]
#[tokio::test]
#[ignore = "requires synchronized disposable PostgreSQL"]
async fn postgres_memory_companion_batches_preserve_content_and_only_index_changes()
-> Result<(), Box<dyn std::error::Error>> {
    use crate::{
        app::memory::router::tests::seed_agent,
        core::{database, settings::Settings},
    };

    let settings = Settings::from_env()?;
    assert_eq!(settings.app_env, "test");
    assert_eq!(settings.database.name, "rust_test");
    let pool = database::pool(&settings.database);
    let mut tx = pool.begin().await?;
    let (_, owner, _) = seed_agent(&mut tx).await?;
    let (_, peer, _) = seed_agent(&mut tx).await?;
    let mut subjects: Vec<_> = (0..=BATCH).map(|_| (Uuid::new_v4(), "Folder")).collect();
    let nodes = companions(&mut tx, "folder", None, Some(owner), &subjects).await?;
    assert_eq!(nodes.len(), subjects.len());
    let ids: Vec<_> = nodes.values().copied().collect();
    let changed = nodes[&subjects[BATCH].0];
    let other = nodes[&subjects[0].0];
    sqlx::query(
        "UPDATE public.memory_items SET search_text='Retained text',content='Retained text',
                content_hash=$2,revision=3 WHERE id=$1",
    )
    .bind(changed)
    .bind(digest("Retained text"))
    .execute(&mut *tx)
    .await?;
    refresh_indexes(&mut tx, &ids).await?;
    let versions = "SELECT id,ctid::text FROM public.memory_items WHERE id=ANY($1) ORDER BY id";
    let before = sqlx::query_as::<_, (Uuid, String)>(versions)
        .bind(&ids)
        .fetch_all(&mut *tx)
        .await?;
    retire_folder_nodes(&mut tx, peer, &ids).await?;
    assert_eq!(
        companions(&mut tx, "folder", None, Some(owner), &subjects).await?,
        nodes
    );
    refresh_indexes(&mut tx, &ids).await?;
    let after = sqlx::query_as::<_, (Uuid, String)>(versions)
        .bind(&ids)
        .fetch_all(&mut *tx)
        .await?;
    assert_eq!(before, after);

    retire_folder_nodes(&mut tx, owner, &[changed]).await?;
    subjects[BATCH].1 = "Renamed";
    assert_eq!(
        companions(&mut tx, "folder", None, Some(owner), &subjects).await?,
        nodes
    );
    refresh_indexes(&mut tx, &[changed, changed, other]).await?;
    let restored: (String, i32, String) = sqlx::query_as(
        "SELECT title,revision,content FROM public.memory_items WHERE id=$1 AND deleted_at IS NULL",
    )
    .bind(changed)
    .fetch_one(&mut *tx)
    .await?;
    assert_eq!(restored, ("Renamed".into(), 3, "Retained text".into()));
    let jobs: Vec<String> = sqlx::query_scalar(
        "SELECT payload->>'source_fingerprint' FROM public.memory_automation_jobs
         WHERE kind='semantic_index' AND payload->>'item_id'=ANY($1)",
    )
    .bind(ids.iter().map(ToString::to_string).collect::<Vec<_>>())
    .fetch_all(&mut *tx)
    .await?;
    assert_eq!(jobs.len(), 2);
    assert_ne!(jobs[0], jobs[1]);
    tx.rollback().await?;
    Ok(())
}
