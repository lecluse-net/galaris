use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::{PgConnection, Postgres, Transaction, types::Json};
use uuid::Uuid;

use super::{catalogue::Scope, read};
use crate::app::{
    document::{TopicResource, agent_topic_resources},
    harness::contracts::InferenceError,
    memory::topic_projection::{MemoriesError, linked_memories},
};

#[derive(Clone, Copy)]
pub(super) struct Sections {
    pub(super) work: bool,
    pub(super) text: bool,
    pub(super) voice: bool,
    pub(super) memories: bool,
    pub(super) documents: bool,
    pub(super) datasets: bool,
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
    let (linked, memory_count) = if sections.memories {
        linked_memories(
            db, topic.id, topic.memory_item_id, scope.user, scope.global, &doc_ids, limit,
        )
        .await?
    } else {
        (Vec::new(), 0)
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
    result["summary"]["memories"] = json!(memory_count);
    result["summary"]["documents"] = json!(documents.len());
    result["summary"]["datasets"] = json!(datasets.len());
    let limit = limit as usize;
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

#[derive(Deserialize, Serialize)]
struct ItemRow {
    item_type: String,
    item_id: Uuid,
    title: String,
    preview: String,
    created_at: DateTime<Utc>,
    metadata: Value,
}

fn preview(text: &str, max_chars: usize) -> String {
    let normalized = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if normalized.chars().count() > max_chars {
        let first = normalized.chars().take(max_chars - 1).collect::<String>();
        format!("{}…", first.trim_end())
    } else {
        normalized
    }
}

pub(super) async fn authorize_items(
    db: &mut Transaction<'_, Postgres>, agent: i32, user: i32, topic: Uuid, items: &[Value],
) -> Result<(), InferenceError> {
    let ids = items.iter().map(|row| {
        serde_json::from_value::<Uuid>(row["item_id"].clone()).map_err(|_| InferenceError::Forbidden)
    }).collect::<Result<Vec<_>, _>>()?;
    let docs = if items.iter().any(|row| row["item_type"] == "document") {
        agent_topic_resources(db, &[topic], user, agent).await
            .map_err(|_| InferenceError::Storage)?.into_iter().map(|d| d.id).collect()
    } else { Vec::new() };
    let allowed = sqlx::query_scalar::<_, bool>(concat!(
        include_str!("tool_candidates.sql"),
        " SELECT count(*)=cardinality($3::uuid[]) FROM candidates
          WHERE item_id=ANY($3) AND (item_type,item_id) IN (
            SELECT item_type,item_id FROM jsonb_to_recordset($4) AS sealed(item_type text,item_id uuid)
          )"
    ))
    .bind(topic).bind(None::<String>).bind(ids).bind(json!(items)).bind(agent).bind(docs)
    .fetch_one(&mut **db).await.map_err(|_| InferenceError::Storage)?;
    allowed.then_some(()).ok_or(InferenceError::Forbidden)
}

pub(super) async fn items(
    db: &mut Transaction<'_, Postgres>,
    agent: i32,
    user: i32,
    id: Uuid,
    kind: Option<String>,
    offset: i64,
    limit: i64,
    selected: Option<&[Uuid]>,
) -> Result<Value, InferenceError> {
    let docs = if matches!(kind.as_deref(), None | Some("document")) {
        agent_topic_resources(db, &[id], user, agent)
            .await
            .map_err(|_| InferenceError::Storage)?
            .into_iter()
            .map(|d| d.id)
            .collect::<Vec<_>>()
    } else {
        vec![]
    };
    let (total, Json(rows)): (i64, Json<Vec<ItemRow>>) =
        sqlx::query_as(concat!(include_str!("tool_candidates.sql"), include_str!("tool_items.sql")))
            .bind(id)
            .bind(kind)
            .bind(offset)
            .bind(limit)
            .bind(agent)
            .bind(&docs)
            .bind(selected)
            .fetch_one(&mut **db)
            .await
            .map_err(|_| InferenceError::Storage)?;
    let items = rows
        .into_iter()
        .map(|mut row| {
            row.preview = preview(&row.preview, 500);
            if row.item_type == "message" {
                let from_text = preview(&row.preview, 120);
                if !from_text.is_empty() {
                    row.title = from_text;
                }
            }
            let mut out =
                serde_json::to_value(row).expect("Topic item has only serializable fields");
            out["topic_id"] = json!(id);
            out
        })
        .collect::<Vec<_>>();
    Ok(json!({"items":items,"total":total,"offset":offset,"limit":limit}))
}
