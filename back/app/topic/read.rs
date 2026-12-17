use caseless::Caseless;
use chrono::{DateTime, Utc};
use serde::Serialize;
use sqlx::{PgConnection, types::Json};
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
