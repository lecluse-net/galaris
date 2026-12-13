use serde::Serialize;
use serde_json::{Value, json};
use sqlx::{PgConnection, types::Json};
use uuid::Uuid;

use super::{catalogue::Scope, read};
use crate::app::document::TopicResource;

#[derive(Clone, Copy)]
pub(super) struct Sections {
    pub(super) work: bool,
    pub(super) text: bool,
    pub(super) voice: bool,
    pub(super) memories: bool,
    pub(super) documents: bool,
    pub(super) datasets: bool,
}

#[derive(sqlx::FromRow, Serialize)]
pub(super) struct LinkedMemory {
    id: Uuid,
    title: String,
    excerpt: String,
    owner_agent_id: Option<i32>,
    visibility: String,
}

pub(super) enum MemoriesError {
    MissingProjection,
    Storage(sqlx::Error),
}
impl From<sqlx::Error> for MemoriesError {
    fn from(error: sqlx::Error) -> Self {
        Self::Storage(error)
    }
}

pub(super) async fn memories(
    db: &mut PgConnection,
    topic: &read::Topic,
    scope: Scope,
    visible_documents: &[Uuid],
) -> Result<Vec<LinkedMemory>, MemoriesError> {
    let Some(projection) = topic.memory_item_id else {
        return Ok(Vec::new());
    };
    let ours: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT FROM public.memory_items WHERE id=$1 AND topic_id=$2
           AND deleted_at IS NULL AND source_managed AND managed_source_kind='topic'
           AND managed_source_ref='topic:'||$2::uuid::text AND owner_agent_id IS NULL AND owner_user_id IS NULL)",
    ).bind(projection).bind(topic.id).fetch_one(&mut *db).await?;
    if !ours {
        return Err(MemoriesError::MissingProjection);
    }
    let mut rows: Vec<LinkedMemory> = sqlx::query_as(
        "SELECT m.id, coalesce(d.title,m.title) AS title, left(m.search_text,800) AS excerpt,
                m.owner_agent_id, coalesce(d.visibility, CASE WHEN m.source_managed AND m.owner_agent_id IS NULL
                    AND m.owner_user_id IS NULL THEN 'public' ELSE 'private' END) AS visibility
         FROM public.memory_links link JOIN public.memory_items m ON m.id=link.target_item_id
         LEFT JOIN public.documents d ON d.id=m.id AND m.node_kind='document'
         WHERE link.source_item_id=$1 AND link.relation_type='topic_contains' AND link.deleted_at IS NULL
           AND m.deleted_at IS NULL AND ($3 OR EXISTS (
                SELECT FROM public.agents g WHERE g.id=m.owner_agent_id AND g.user_id=$2 AND g.deleted_at IS NULL
           ))
           AND (m.node_kind<>'document' OR d.id=ANY($4))
         ORDER BY coalesce(d.title,m.title),m.id LIMIT 5000",
    ).bind(projection).bind(scope.user).bind(scope.global).bind(visible_documents).fetch_all(db).await?;
    for row in &mut rows {
        row.excerpt = row.excerpt.split_whitespace().collect::<Vec<_>>().join(" ");
    }
    Ok(rows)
}

pub(super) async fn dossier(
    db: &mut PgConnection,
    topic: read::Topic,
    scope: Scope,
    sections: Sections,
    resources: Vec<TopicResource>,
    limit: i64,
) -> Result<Value, MemoriesError> {
    let rows: Json<Value> = sqlx::query_scalar(include_str!("content.sql"))
        .bind(topic.id)
        .bind(scope.user)
        .bind(scope.global)
        .bind(sections.work)
        .bind(sections.text)
        .bind(sections.voice)
        .bind(limit)
        .fetch_one(&mut *db)
        .await?;
    let mut result = rows.0;
    let doc_ids: Vec<_> = resources
        .iter()
        .filter(|value| !value.data)
        .map(|value| value.id)
        .collect();
    let mut linked = if sections.memories {
        memories(db, &topic, scope, &doc_ids).await?
    } else {
        Vec::new()
    };
    let mut documents = Vec::new();
    let mut datasets = Vec::new();
    for resource in resources {
        if resource.data && sections.datasets {
            datasets.push(json!({"id":resource.id,"title":resource.title}));
        } else if !resource.data && sections.documents {
            documents.push(resource);
        }
    }
    result["summary"]["memories"] = json!(linked.len());
    result["summary"]["documents"] = json!(documents.len());
    result["summary"]["datasets"] = json!(datasets.len());
    let limit = limit as usize;
    linked.truncate(limit);
    // The dossier selects its first page after case-insensitive title sorting.
    documents.sort_by_cached_key(|resource| (read::casefold(&resource.title), resource.id));
    let documents: Vec<_> = documents.into_iter().take(limit).map(|resource| {
        json!({"id":resource.id,"title":resource.title,"filename":resource.filename})
    }).collect();
    datasets.truncate(limit);
    result["topic"] = json!(topic);
    result["memories"] = json!(linked);
    result["documents"] = json!(documents);
    result["datasets"] = json!(datasets);
    Ok(result)
}
