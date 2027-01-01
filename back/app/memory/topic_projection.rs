//! Only the canonical Topic owner may publish an ownerless Topic projection.

use caseless::Caseless;
use serde_json::{Value, json};
use sqlx::{PgConnection, types::Json};
use uuid::Uuid;

use super::projection::{digest, fingerprint, snapshot_revision, stage_index, strip};

use crate::app::topic::projections::{self, LinkedMemory, MemoriesError};
pub(crate) use crate::app::topic::projections::TopicProjection;

pub(crate) fn subscribe() {
    projections::LINKED.subscribe(|(db, topic, item, user, global, docs, limit)| {
        Box::pin(linked_memories(db, topic, item, user, global, docs, limit))
    }).expect("Topic memory reads already bound");
    projections::CHANGED.subscribe(|(db, projection)| Box::pin(async move {
        sync_topic_projection(db, projection).await.map_err(projection_error)
    })).expect("Topic updates already bound");
    projections::MOVED.subscribe(|(db, source, target, selected)| Box::pin(async move {
        move_topic_links(db, source, target, selected).await.map_err(projection_error)
    })).expect("Topic moves already bound");
    projections::RETIRED.subscribe(|(db, topic, item, cleanup)| Box::pin(async move {
        purge_topic_projection(db, topic, item, cleanup).await.map_err(projection_error)
    })).expect("Topic retirement already bound");
}

fn projection_error(error: ProjectionError) -> projections::ProjectionError {
    match error {
        ProjectionError::Conflict => projections::ProjectionError::Conflict,
        ProjectionError::Storage(error) => projections::ProjectionError::Storage(error),
    }
}

/// The dossier requests one page. The full links view requests all
/// authorized entries. Both counts cover the complete visible set.
pub(crate) async fn linked_memories(
    db: &mut PgConnection,
    topic: Uuid,
    projection: Option<Uuid>,
    user: i32,
    global: bool,
    visible_documents: &[Uuid],
    limit: Option<i64>,
) -> Result<(Vec<LinkedMemory>, i64), MemoriesError> {
    let Some(projection) = projection else {
        return Ok((Vec::new(), 0));
    };
    let ours: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT FROM public.memory_items WHERE id=$1 AND topic_id=$2
           AND deleted_at IS NULL AND source_managed AND managed_source_kind='topic'
           AND managed_source_ref='topic:'||$2::uuid::text AND owner_agent_id IS NULL AND owner_user_id IS NULL)",
    ).bind(projection).bind(topic).fetch_one(&mut *db).await?;
    if !ours {
        return Err(MemoriesError::MissingProjection);
    }
    let mut rows: Vec<LinkedMemory> = sqlx::query_as(
        "WITH visible AS (
         SELECT m.id, coalesce(d.title,m.title) AS title,
                m.owner_agent_id, coalesce(d.visibility, CASE WHEN m.source_managed AND m.owner_agent_id IS NULL
                    AND m.owner_user_id IS NULL THEN 'public' ELSE 'private' END) AS visibility
         FROM public.memory_links link JOIN public.memory_items m ON m.id=link.target_item_id
         LEFT JOIN public.documents d ON d.id=m.id AND m.node_kind='document'
         WHERE link.source_item_id=$1 AND link.relation_type='topic_contains' AND link.deleted_at IS NULL
           AND m.deleted_at IS NULL AND ($3 OR EXISTS (
                SELECT FROM public.agents g WHERE g.id=m.owner_agent_id AND g.user_id=$2 AND g.deleted_at IS NULL
           ))
           AND (m.node_kind<>'document' OR d.id=ANY($4))
         ), page AS (
            SELECT v.*,count(*) OVER() AS total FROM visible v ORDER BY title,id LIMIT $5
         )
         SELECT p.*,m.search_text AS excerpt FROM page p
         JOIN public.memory_items m ON m.id=p.id ORDER BY p.title,p.id",
    )
    .bind(projection)
    .bind(user)
    .bind(global)
    .bind(visible_documents)
    .bind(limit)
    .fetch_all(db)
    .await?;
    for row in &mut rows {
        row.excerpt = row.excerpt.split_whitespace().collect::<Vec<_>>().join(" ");
    }
    let total = rows.first().map_or(0, |row| row.total);
    Ok((rows, total))
}

/// Resolve only the live projection belonging to this Topic.
pub(super) async fn current_item(
    db: &mut PgConnection,
    topic: Option<Uuid>,
) -> Result<Option<Uuid>, sqlx::Error> {
    let Some(topic) = topic else {
        return Ok(None);
    };
    sqlx::query_scalar(
        "SELECT m.id FROM public.topics t JOIN public.memory_items m ON m.id=t.memory_item_id
         WHERE t.id=$1 AND t.deleted_at IS NULL AND m.deleted_at IS NULL
           AND m.owner_agent_id IS NULL AND m.owner_user_id IS NULL
           AND m.source_managed AND m.managed_source_kind='topic'
           AND m.topic_id=t.id AND m.managed_source_ref='topic:'||t.id::text FOR SHARE OF t,m",
    )
    .bind(topic)
    .fetch_optional(db)
    .await
}

pub(crate) enum ProjectionError {
    Conflict,
    Storage(sqlx::Error),
}

impl From<sqlx::Error> for ProjectionError {
    fn from(error: sqlx::Error) -> Self {
        Self::Storage(error)
    }
}

#[derive(sqlx::FromRow)]
struct ExistingProjection {
    id: Uuid,
    is_ours: bool,
    is_live: bool,
    provider_code: String,
    content_hash: String,
    title: String,
    keywords: Json<Vec<String>>,
    metadata: Value,
    content_type: String,
    media_type: String,
    content_profile_version: Option<i32>,
    semantic_fingerprint: String,
    updated_by: Option<i32>,
}

/// Stage the body, exact source, revision and indexing intent in the Topic
/// command's transaction. No arbitrary memory identifier may be overwritten.
pub(crate) async fn sync_topic_projection(
    db: &mut PgConnection,
    projection: TopicProjection<'_>,
) -> Result<Uuid, ProjectionError> {
    let TopicProjection {
        author,
        topic,
        current,
        title,
        html,
        search_text,
        keywords,
        language,
    } = projection;
    let reference = format!("topic:{topic}");
    persist_html(
        db,
        ManagedHtml {
            kind: "topic",
            reference: &reference,
            owner: None,
            topic: Some(topic),
            author: Some(author),
            title,
            html,
            search_text,
            keywords,
            current,
            metadata: json!({"memory_role":"topic","topic_id":topic,"language":language}),
            filename: format!("topic-{topic}.md"),
        },
    )
    .await
}

/// Private projections and Topics use the same revision, storage and
/// provenance contract. The source transaction has already locked its row.
pub(super) struct ManagedHtml<'a> {
    pub(super) kind: &'static str,
    pub(super) reference: &'a str,
    pub(super) owner: Option<i32>,
    pub(super) topic: Option<Uuid>,
    pub(super) author: Option<i32>,
    pub(super) current: Option<Uuid>,
    pub(super) title: &'a str,
    pub(super) html: &'a str,
    pub(super) search_text: &'a str,
    pub(super) keywords: &'a [String],
    pub(super) metadata: Value,
    pub(super) filename: String,
}

pub(super) async fn persist_html(
    db: &mut PgConnection,
    projection: ManagedHtml<'_>,
) -> Result<Uuid, ProjectionError> {
    let ManagedHtml {
        kind,
        reference,
        owner,
        topic,
        author,
        current,
        title,
        html,
        search_text,
        keywords,
        mut metadata,
        filename,
    } = projection;
    if !matches!(
        (kind, owner, topic),
        ("topic", None, Some(_))
            | (
                "agent"
                    | "goal"
                    | "goal_cycle"
                    | "media_analysis"
                    | "process_definition"
                    | "process_run",
                Some(_),
                None
            )
    ) {
        return Err(ProjectionError::Conflict);
    }
    let existing: Vec<ExistingProjection> = sqlx::query_as(
        "SELECT id, coalesce(source_managed AND read_only AND node_kind = 'memory'
                    AND managed_source_kind = $4 AND managed_source_ref = $1 AND topic_id IS NOT DISTINCT FROM $2
                    AND owner_agent_id IS NOT DISTINCT FROM $5 AND owner_user_id IS NULL, false) AS is_ours,
                deleted_at IS NULL AS is_live, provider_code, content_hash, title, keywords,
                metadata, content_type, media_type, content_profile_version, semantic_fingerprint, updated_by
         FROM public.memory_items
         WHERE (managed_source_kind = $4 AND managed_source_ref = $1) OR id = $3
         ORDER BY id FOR UPDATE",
    )
    .bind(&reference)
    .bind(topic)
    .bind(current)
    .bind(kind)
    .bind(owner)
    .fetch_all(&mut *db)
    .await?;
    if existing.len() > 1
        || (kind == "media_analysis" && !existing.is_empty())
        || existing
            .iter()
            .any(|row| !row.is_ours || !row.is_live || row.provider_code != "native")
    {
        return Err(ProjectionError::Conflict);
    }

    let mut source_metadata = metadata.clone();
    source_metadata["managed_projection"] = json!(true);
    if !filename.is_empty() {
        metadata["memory_filename"] = json!(filename);
    }
    let keywords = normalized_memory_keywords(keywords);
    let content_hash = digest(html);
    let semantic = fingerprint(&content_hash, title, &keywords.0, "text", "text/html", "");
    let size = i64::try_from(html.len()).map_err(|_| ProjectionError::Conflict)?;
    let creating = existing.is_empty();
    let (id, changed, needs_index) = if let Some(row) = existing.into_iter().next() {
        let body_changed = row.content_hash != content_hash;
        let keywords_changed = row.keywords.0 != keywords.0;
        let changed = body_changed
            || keywords_changed
            || row.title != title
            || row.metadata != metadata
            || row.content_type != "text"
            || row.media_type != "text/html"
            || row.content_profile_version != Some(1);
        let needs_index = row.semantic_fingerprint != semantic;
        if changed || needs_index || (author.is_some() && row.updated_by != author) {
            // ORM flushes the projection, then the new revision. Preserve
            // that optimistic lock sequence across alternating writers.
            sqlx::query(
                "UPDATE public.memory_items SET
                   resource_id = coalesce($2, resource_id), content = $3, title = $4, keywords = $5,
                   metadata = $6, content_hash = $7, size_bytes = $8, search_text = $9,
                   semantic_fingerprint = $10, content_type = 'text', media_type = 'text/html',
                   content_profile_version = 1, updated_by = coalesce($13,updated_by),
                   lock_version = lock_version + CASE WHEN $12 THEN 2 ELSE 1 END,
                   updated_at = CASE WHEN $11 THEN now() ELSE updated_at END,
                   revision = revision + (CASE WHEN $12 THEN 1 ELSE 0 END)
                 WHERE id = $1",
            )
            .bind(row.id)
            .bind(body_changed.then(|| Uuid::new_v4().to_string()))
            .bind(html)
            .bind(title)
            .bind(&keywords)
            .bind(&metadata)
            .bind(&content_hash)
            .bind(size)
            .bind(search_text)
            .bind(&semantic)
            .bind(body_changed || keywords_changed)
            .bind(changed)
            .bind(author)
            .execute(&mut *db)
            .await?;
        }
        (row.id, changed, needs_index)
    } else {
        let id = Uuid::new_v4();
        sqlx::query(
            "INSERT INTO public.memory_items
               (id, topic_id, resource_id, content, title, content_type, media_type,
                content_profile_version, keywords, metadata, read_only, source_managed,
                managed_source_kind, managed_source_ref, content_hash, size_bytes, search_text,
                semantic_fingerprint,created_by,updated_by,title_is_projection,owner_agent_id)
             VALUES ($1,$2,$3,$4,$5,'text','text/html',1,$6,$7,true,true,$14,$8,$9,$10,$11,$12,$13,$13,true,$15)",
        )
        .bind(id).bind(topic).bind(Uuid::new_v4().to_string()).bind(html).bind(title)
        .bind(&keywords).bind(&metadata).bind(&reference).bind(&content_hash).bind(size)
        .bind(search_text).bind(&semantic).bind(author).bind(kind).bind(owner)
        .execute(&mut *db).await?;
        (id, true, true)
    };
    sqlx::query(
        "INSERT INTO public.memory_sources(id,item_id,source_kind,source_ref,excerpt,content_hash,metadata)
         VALUES ($1,$2,$7,$3,left($4,8000),$5,$6)
         ON CONFLICT (item_id,source_kind,source_ref) DO UPDATE
         SET excerpt=excluded.excerpt, content_hash=excluded.content_hash, metadata=excluded.metadata
         WHERE (memory_sources.excerpt,memory_sources.content_hash,memory_sources.metadata)
           IS DISTINCT FROM (excluded.excerpt,excluded.content_hash,excluded.metadata)",
    )
    .bind(Uuid::new_v4()).bind(id).bind(&reference).bind(search_text)
    .bind(&content_hash).bind(&source_metadata).bind(kind)
    .execute(&mut *db).await?;
    if changed {
        snapshot_revision(db, id, None).await?;
    }
    if needs_index {
        stage_index(db, id, &semantic).await?;
    }
    if changed && !creating {
        super::realtime::projection_updated(db, id).await?;
    }
    Ok(id)
}

fn normalized_memory_keywords(keywords: &[String]) -> Json<Vec<String>> {
    let mut seen = std::collections::HashSet::new();
    Json(
        keywords
            .iter()
            .map(|value| strip(value))
            .filter(|value| !value.is_empty())
            .map(str::to_owned)
            .filter(|value| seen.insert(value.chars().default_case_fold().collect::<String>()))
            .collect(),
    )
}

/// Move only the links owned by the two exact Topic projections. Both Topics
/// are transaction-locked by the caller before entering this operation.
pub(crate) async fn move_topic_links(
    db: &mut PgConnection,
    source: (Uuid, Uuid),
    target: (Uuid, Uuid),
    selected: Option<&[Uuid]>,
) -> Result<u64, ProjectionError> {
    let (source_topic, source) = source;
    let (target_topic, target) = target;
    if source == target {
        return Err(ProjectionError::Conflict);
    }
    let projections: Vec<Uuid> = sqlx::query_scalar(
        "SELECT id FROM public.memory_items WHERE ((topic_id=$1 AND id=$2) OR (topic_id=$3 AND id=$4))
         AND deleted_at IS NULL AND node_kind='memory'
         AND source_managed AND read_only AND owner_user_id IS NULL AND owner_agent_id IS NULL
         AND managed_source_kind='topic' AND managed_source_ref='topic:'||topic_id::text
         ORDER BY id FOR UPDATE",
    ).bind(source_topic).bind(source).bind(target_topic).bind(target).fetch_all(&mut *db).await?;
    if projections.len() != 2 {
        return Err(ProjectionError::Conflict);
    }
    let matches: Vec<Uuid> = sqlx::query_scalar(
        "SELECT link.target_item_id FROM public.memory_links link
         JOIN public.memory_items item ON item.id=link.target_item_id
         WHERE link.source_item_id=$1 AND link.relation_type='topic_contains' AND link.deleted_at IS NULL
           AND ($2::uuid[] IS NULL OR (item.deleted_at IS NULL AND link.target_item_id=ANY($2)))
         ORDER BY link.target_item_id FOR UPDATE OF link",
    ).bind(source).bind(selected).fetch_all(&mut *db).await?;
    if selected.is_some_and(|ids| ids.len() != matches.len()) {
        return Err(ProjectionError::Conflict);
    }

    // The target cannot contain itself after a merge.
    sqlx::query(
        "DELETE FROM public.memory_links WHERE source_item_id=$1 AND target_item_id=$2
         AND relation_type='topic_contains' AND target_item_id=ANY($3)",
    )
    .bind(source)
    .bind(target)
    .bind(&matches)
    .execute(&mut *db)
    .await?;

    // A previous tombstone at the destination is revived instead of creating
    // a duplicate edge. Its metadata belongs to the source if being revived.
    sqlx::query(
        "UPDATE public.memory_links t SET deleted_at=NULL, deleted_by=NULL, metadata=s.metadata,
           confidence=s.confidence,suggested=s.suggested,updated_at=now()
         FROM public.memory_links s
         WHERE s.source_item_id=$1 AND t.source_item_id=$2 AND s.target_item_id=ANY($3)
           AND t.target_item_id=s.target_item_id AND s.relation_type='topic_contains'
           AND t.relation_type=s.relation_type AND t.deleted_at IS NOT NULL",
    )
    .bind(source)
    .bind(target)
    .bind(&matches)
    .execute(&mut *db)
    .await?;
    sqlx::query(
        "DELETE FROM public.memory_links s USING public.memory_links t
         WHERE s.source_item_id=$1 AND t.source_item_id=$2 AND s.target_item_id=ANY($3)
           AND t.target_item_id=s.target_item_id AND s.relation_type='topic_contains'
           AND t.relation_type=s.relation_type",
    )
    .bind(source)
    .bind(target)
    .bind(&matches)
    .execute(&mut *db)
    .await?;
    sqlx::query(
        "UPDATE public.memory_links SET source_item_id=$2 WHERE source_item_id=$1
         AND target_item_id=ANY($3) AND relation_type='topic_contains' AND deleted_at IS NULL",
    )
    .bind(source)
    .bind(target)
    .bind(&matches)
    .execute(&mut *db)
    .await?;

    // The contact-aware graph stores exact provenance separate from legacy
    // links. Carry only the requested memberships, never the contacts or items.
    sqlx::query(
        "INSERT INTO public.memory_topic_contact_scopes(id,owner_agent_id,topic_item_id,contact_item_id)
         SELECT gen_random_uuid(), s.owner_agent_id, $2, s.contact_item_id
         FROM public.memory_topic_contact_scopes s WHERE s.topic_item_id=$1 AND EXISTS (
           SELECT FROM public.memory_topic_contact_items m WHERE m.scope_id=s.id
           AND ($3::uuid[] IS NULL OR m.item_id=ANY($3))
         )
         ON CONFLICT(owner_agent_id,topic_item_id,contact_item_id) DO NOTHING",
    ).bind(source).bind(target).bind(selected).execute(&mut *db).await?;
    sqlx::query(
        "DELETE FROM public.memory_topic_contact_items m USING public.memory_topic_contact_scopes s,
            public.memory_topic_contact_scopes target_scope, public.memory_topic_contact_items duplicate
         WHERE m.scope_id=s.id AND s.topic_item_id=$1 AND target_scope.topic_item_id=$2
           AND target_scope.owner_agent_id=s.owner_agent_id AND target_scope.contact_item_id=s.contact_item_id
           AND duplicate.scope_id=target_scope.id AND duplicate.item_id=m.item_id
           AND ($3::uuid[] IS NULL OR m.item_id=ANY($3))",
    ).bind(source).bind(target).bind(selected).execute(&mut *db).await?;
    sqlx::query(
        "UPDATE public.memory_topic_contact_items m SET scope_id=t.id
         FROM public.memory_topic_contact_scopes s JOIN public.memory_topic_contact_scopes t
           ON t.owner_agent_id=s.owner_agent_id AND t.contact_item_id=s.contact_item_id
         WHERE m.scope_id=s.id AND s.topic_item_id=$1 AND t.topic_item_id=$2
           AND ($3::uuid[] IS NULL OR m.item_id=ANY($3))",
    )
    .bind(source)
    .bind(target)
    .bind(selected)
    .execute(&mut *db)
    .await?;
    sqlx::query(
        "DELETE FROM public.memory_topic_contact_scopes s WHERE s.topic_item_id=$1
         AND NOT EXISTS (SELECT FROM public.memory_topic_contact_items m WHERE m.scope_id=s.id)",
    )
    .bind(source)
    .execute(db)
    .await?;
    Ok(matches.len() as u64)
}

/// A retired Topic cannot leave a projection readable outside its source.
/// The caller owns the locked Topic and this function locks exactly its Memory.
pub(crate) async fn purge_topic_projection(
    db: &mut PgConnection,
    topic: Uuid,
    current: Option<Uuid>,
    cleanup_available: bool,
) -> Result<(), ProjectionError> {
    use super::forgetting::{ContactForgetError, Projection, inventory_storage};

    let reference = format!("topic:{topic}");
    let records: Vec<(Uuid, bool, String)> = sqlx::query_as(
        "SELECT id, coalesce(source_managed AND read_only AND node_kind='memory'
                   AND managed_source_kind='topic' AND managed_source_ref=$1 AND topic_id=$2
                   AND owner_agent_id IS NULL AND owner_user_id IS NULL,false),
                content_hash
         FROM public.memory_items item
         WHERE (managed_source_kind='topic' AND managed_source_ref=$1) OR id=$3
         ORDER BY id FOR UPDATE",
    )
    .bind(&reference)
    .bind(topic)
    .bind(current)
    .fetch_all(&mut *db)
    .await?;
    let [(item, true, hash)] = records.as_slice() else {
        return if records.is_empty() && current.is_none() {
            Ok(())
        } else {
            Err(ProjectionError::Conflict)
        };
    };
    // Keep ownership evidence and cleanup intents in the retirement transaction.
    // The worker rechecks shared references and archives after commit.
    let (_, files) = inventory_storage(db, *item, &[], Projection::Topic)
        .await
        .map_err(|error| match error {
            ContactForgetError::Database(cause) => ProjectionError::Storage(cause),
            _ => ProjectionError::Conflict,
        })?;
    if !cleanup_available && (!files.legacy.is_empty() || !files.managed.is_empty()) {
        return Err(ProjectionError::Conflict);
    }
    super::legacy_cleanup::enqueue(db, &files.legacy).await?;
    super::managed_cleanup::enqueue(db, &files.managed).await?;
    sqlx::query(
        "UPDATE public.memory_candidates SET title='Forgotten memory',content='[forgotten]',
           keywords='[]'::jsonb,status='rejected',metadata=$2 WHERE target_item_id=$1",
    )
    .bind(item)
    .bind(json!({"forget_kind":"explicit","forgotten_content_hash":hash}))
    .execute(&mut *db)
    .await?;
    sqlx::query("DELETE FROM public.memory_items WHERE id=$1")
        .bind(item)
        .execute(db)
        .await?;
    Ok(())
}
