use caseless::Caseless;
use chrono::{DateTime, Utc};
use serde::Serialize;
use sqlx::{PgConnection, Postgres, Transaction, types::Json};
use uuid::Uuid;

#[derive(sqlx::FromRow, Serialize)]
pub(super) struct Topic {
    pub(super) id: Uuid,
    pub(super) revision: i32,
    title: String,
    description: String,
    keywords: Json<Vec<String>>,
    pub(super) memory_item_id: Option<Uuid>,
    created_at: DateTime<Utc>,
    updated_at: Option<DateTime<Utc>>,
}

#[derive(sqlx::FromRow, Serialize)]
pub(super) struct TopicRef {
    pub(super) id: Uuid,
    title: String,
}

pub(super) async fn detail(db: &mut PgConnection, id: Uuid) -> Result<Option<Topic>, sqlx::Error> {
    sqlx::query_as(
        "SELECT id, revision, title, description, keywords, memory_item_id, created_at, updated_at
         FROM public.topics WHERE id = $1 AND deleted_at IS NULL",
    )
    .bind(id)
    .fetch_optional(db)
    .await
}

pub(super) async fn refs(
    db: &mut PgConnection,
    ids: &[Uuid],
) -> Result<Vec<TopicRef>, sqlx::Error> {
    sqlx::query_as(
        "SELECT id, title FROM public.topics
         WHERE id = ANY($1) AND deleted_at IS NULL ORDER BY title, id",
    )
    .bind(ids)
    .fetch_all(db)
    .await
}

/// Bound the catalogue visible to a live, closed-choice topic decision.
/// The request embeds descriptions, so the caller rechecks the shortlist
/// before both transport and publication.
pub(crate) async fn shortlist(
    db: &mut Transaction<'_, Postgres>,
    activity: &str,
) -> Result<std::collections::BTreeMap<String, String>, sqlx::Error> {
    let rows=sqlx::query_as::<_,(String,String)>(
        "WITH terms AS(SELECT plainto_tsquery('simple',left($1,4000)) AS q)
         SELECT t.id::text,jsonb_build_object('title',t.title,'description',left(t.description,1000),
               'keywords',left(t.keywords::text,500))::text
         FROM topics t CROSS JOIN terms WHERE t.deleted_at IS NULL
         ORDER BY ts_rank(to_tsvector('simple',concat_ws(' ',t.title,left(t.description,4000),left(t.keywords::text,1000))),terms.q) DESC,
            t.updated_at DESC NULLS LAST,t.id LIMIT 100 FOR SHARE OF t")
        .bind(activity).fetch_all(&mut **db).await?;
    Ok(rows.into_iter().collect())
}

pub(crate) async fn lock_existing(
    db: &mut Transaction<'_, Postgres>,
    topic_id: Uuid,
) -> Result<bool, sqlx::Error> {
    lock_topics(db, &[topic_id]).await
}

/// Pin the owning Topic before the indexer rechecks and locks its companion.
/// Keep this read separate so that a wait on an edit precedes the fresh
/// statement used to verify title, fingerprint and live projection metadata.
pub(crate) async fn lock_projection(
    db: &mut PgConnection,
    item: Uuid,
) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT EXISTS(SELECT FROM public.topics
         WHERE memory_item_id=$1 AND deleted_at IS NULL FOR SHARE)",
    )
    .bind(item)
    .fetch_one(db)
    .await
}

/// The caller supplies distinct IDs. Order their locks consistently across
/// concurrent classifications before touching any document.
pub(super) async fn lock_topics(
    db: &mut Transaction<'_, Postgres>,
    ids: &[Uuid],
) -> Result<bool, sqlx::Error> {
    if ids.is_empty() {
        return Ok(true);
    }
    let topics = sqlx::query_scalar::<_, Uuid>(
        "SELECT id FROM public.topics WHERE id=ANY($1) AND deleted_at IS NULL ORDER BY id FOR SHARE",
    )
    .bind(ids)
    .fetch_all(&mut **db)
    .await?;
    Ok(topics.len() == ids.len())
}

pub(super) struct ChangeSnapshot {
    pub(super) revisions: Vec<(Uuid, i32)>,
    pub(super) retired: Option<i32>,
    pub(super) last_split: Option<Uuid>,
    pub(super) members: Option<String>,
}

/// Pin all Topic revisions in the same order as edits. An approval replay
/// also needs the last split destination or the retired merge source.
pub(super) async fn lock_change(
    db: &mut PgConnection,
    ids: &[Uuid],
    merge: bool,
) -> Result<ChangeSnapshot, sqlx::Error> {
    let source = ids[0];
    let rows = sqlx::query_as::<_, (Uuid, i32, bool, Option<String>)>(
        "SELECT id,revision,deleted_at IS NOT NULL,metadata->'split_topic_ids'->>-1
         FROM public.topics WHERE id=ANY($1) AND (deleted_at IS NULL OR ($2 AND id=$3))
         ORDER BY id FOR UPDATE",
    )
    .bind(ids)
    .bind(merge)
    .bind(source)
    .fetch_all(&mut *db)
    .await?;
    let mut revisions = Vec::with_capacity(rows.len());
    let mut retired = None;
    let mut last_split = None;
    for (id, revision, deleted, split) in rows {
        if deleted {
            retired = Some(revision);
        } else {
            revisions.push((id, revision));
            if id == source {
                last_split = split.and_then(|value| value.parse().ok());
            }
        }
    }
    // Membership may change without advancing a Topic revision. Read it in a
    // fresh statement after any wait on the owner locks.
    let members = if merge && revisions.len() == ids.len() {
        Some(sqlx::query_scalar(
            "SELECT encode(sha256(convert_to(coalesce(string_agg(kind||':'||ref,',' ORDER BY kind,ref),''),'UTF8')),'hex') FROM (
            SELECT 'work' AS kind,id::text ref FROM public.work WHERE topic_id=$1
            UNION ALL SELECT 'msg',id::text FROM public.messenger_messages WHERE topic_id=$1
            UNION ALL SELECT 'room',id::text FROM public.messenger_rooms WHERE topic_id=$1
            UNION ALL SELECT 'round',id::text FROM public.conversation_rounds WHERE topic_id=$1
            UNION ALL SELECT 'document',id::text FROM public.documents WHERE topic_id=$1
            UNION ALL SELECT 'data',id::text FROM public.datasets WHERE topic_id=$1
            UNION ALL SELECT 'edge',l.target_item_id::text FROM public.memory_links l JOIN public.topics t ON t.memory_item_id=l.source_item_id
            WHERE t.id=$1 AND l.deleted_at IS NULL AND l.relation_type='topic_contains') members",
        )
        .bind(source)
        .fetch_one(db)
        .await?)
    } else {
        None
    };
    Ok(ChangeSnapshot { revisions, retired, last_split, members })
}

pub(super) fn casefold(value: &str) -> String {
    value.chars().default_case_fold().collect()
}

pub(super) async fn keywords(db: &mut PgConnection) -> Result<Vec<String>, sqlx::Error> {
    let rows = sqlx::query_scalar::<_, String>(
        "SELECT DISTINCT keyword.value FROM public.topics AS topic
         CROSS JOIN LATERAL jsonb_array_elements_text(topic.keywords) AS keyword(value)
         WHERE topic.deleted_at IS NULL",
    )
    .fetch_all(db)
    .await?;
    let mut result: Vec<_> = rows
        .iter()
        .map(|value| value.trim())
        .filter(|value| !value.is_empty())
        .collect();
    result.sort_unstable();
    result.dedup();
    result.sort_by_cached_key(|value| casefold(value));
    Ok(result.into_iter().map(str::to_owned).collect())
}

// Representative associations come from each canonical source. The authorization
// query and the associations share one snapshot in the caller's transaction.
pub(super) async fn conversation(
    db: &mut PgConnection,
    connection: i32,
    room: &str,
    actor_id: i32,
    global: bool,
) -> Result<Option<Vec<Topic>>, sqlx::Error> {
    let allowed: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM public.connections AS connection
         JOIN public.agents AS agent ON agent.id = connection.agent_id
         WHERE connection.id = $1 AND ($3 OR (agent.deleted_at IS NULL AND agent.user_id = $2)))",
    )
    .bind(connection)
    .bind(actor_id)
    .bind(global)
    .fetch_one(&mut *db)
    .await?;
    if !allowed {
        return Ok(None);
    }
    sqlx::query_as(
        "WITH attached AS (
            SELECT topic_id FROM public.work
            WHERE messenger_connection_id = $1 AND message_group_id = $2
                AND deleted_at IS NULL
            UNION
            SELECT topic_id FROM public.messenger_messages
            WHERE connection_id = $1 AND room_id = $2 AND deleted_at IS NULL
            UNION
            SELECT topic_id FROM public.messenger_rooms
            WHERE connection_id = $1 AND external_id = $2 AND deleted_at IS NULL
         )
         SELECT topic.id, topic.revision, topic.title, topic.description, topic.keywords,
                topic.memory_item_id, topic.created_at, topic.updated_at
         FROM public.topics AS topic JOIN attached ON attached.topic_id = topic.id
         WHERE topic.deleted_at IS NULL
         ORDER BY topic.updated_at DESC NULLS LAST, topic.created_at DESC, topic.id",
    )
    .bind(connection)
    .bind(room)
    .fetch_all(db)
    .await
    .map(Some)
}
