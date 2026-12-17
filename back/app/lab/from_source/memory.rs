//! Freeze the Dream extraction input and a portable, locally numbered recall corpus.
use super::*;
use crate::core::editorial::redact_secrets;
use chrono::{DateTime, SecondsFormat, Utc};

mod conversation;
#[cfg(test)]
mod tests;
mod work;

#[derive(sqlx::FromRow, PartialEq)]
struct Source {
    agent_id: i32,
    contact: Option<Uuid>,
    topic_id: Uuid,
    topic_item: Option<Uuid>,
    name: String,
    revision: Option<i32>,
    created_at: DateTime<Utc>,
    topic: Value,
    work: Option<Value>,
}

fn timestamp(value: DateTime<Utc>) -> String {
    value.to_rfc3339_opts(
        if value.timestamp_subsec_micros() == 0 {
            SecondsFormat::Secs
        } else {
            SecondsFormat::Micros
        },
        true,
    )
}

fn clip(text: &str, max: usize) -> String {
    text.chars().take(max).collect()
}

fn clean(text: &str) -> String {
    redact_secrets(text.trim()).unwrap_or_else(|| "[sensitive content omitted]".into())
}

fn first(data: &Value, keys: &[&str]) -> String {
    keys.iter()
        .find_map(|k| match &data[*k] {
            Value::String(s) if !s.is_empty() => Some(s.trim().to_owned()),
            Value::Number(n) => Some(n.to_string()),
            _ => None,
        })
        .unwrap_or_default()
}

fn corpus(hits: Vec<Value>) -> Result<(Vec<Value>, Vec<Value>), ApiError> {
    let mut memories = vec![];
    let mut identities = vec![];
    let mut seen = std::collections::HashSet::new();
    for hit in hits.iter().take(10) {
        let item = &hit["item"];
        let id = item["id"].as_str().ok_or_else(invalid)?;
        if !seen.insert(id) {
            continue;
        }
        let text = hit["excerpt"]
            .as_str()
            .ok_or_else(invalid)?
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ");
        if text.is_empty() {
            continue;
        }
        let local = format!("memory-{:03}", memories.len() + 1);
        let keywords: Vec<_> = item["keywords"]
            .as_array()
            .into_iter()
            .flatten()
            .take(20)
            .collect();
        // The Lab corpus is a frozen reference, never a writable production target.
        memories.push(
            json!({"id":local,"title":item["title"],"content":clip(&text,8000),
            "keywords":keywords,"score":hit["score"],"temporal":item["temporal"],
            "revision":item["revision"],"can_enrich":false}),
        );
        identities.push(json!({"local_id":local,"production_memory_id":id}));
    }
    Ok((memories, identities))
}

async fn read(
    tx: &mut Tx,
    headers: &HeaderMap,
    id: Uuid,
    owner: Option<i32>,
) -> Result<(Source, Value), ApiError> {
    let mut source = sqlx::query_as::<_, Source>(include_str!("memory/source.sql"))
        .bind(id)
        .bind(owner)
        .fetch_optional(&mut **tx)
        .await?
        .ok_or_else(|| crate::app::lab::datasets::cases::missing(headers))?;
    let at = timestamp(source.created_at);
    let mut input = if let Some(record) = &mut source.work {
        crate::app::work::result_content::hydrate(tx, id, &mut record["execution_result"]).await?;
        work::context(record, &at)
    } else {
        conversation::context(tx, id, source.agent_id).await?
    };
    let timezone = std::env::var("TZ")
        .ok()
        .and_then(|v| v.trim().parse::<chrono_tz::Tz>().ok())
        .unwrap_or(chrono_tz::UTC);
    input["timezone"] = json!(timezone.name());
    input["topic"] = source.topic.clone();
    input["source_at"] = json!(at);
    Ok((source, input))
}

pub(in crate::app::lab) async fn load(
    mut tx: Tx,
    state: &AppState,
    actor: &Actor,
    headers: &HeaderMap,
    source: Uuid,
    owner: Option<i32>,
) -> Result<(Tx, Capture), ApiError> {
    let (mut record, mut input) = read(&mut tx, headers, source, owner).await?;
    // Like Topic.project_memory, publish a missing projection before recall.
    // Contact-scoped recall resolves the durable topic/contact pair in its own session.
    if record.topic_item.is_none() {
        record.topic_item = Some(
            crate::app::topic::ensure_memory(&mut tx, record.topic_id, actor.user.id)
                .await?
                .ok_or_else(invalid)?,
        );
    }
    let current = input["current"].as_array().ok_or_else(invalid)?;
    if !(1..=20).contains(&current.len()) {
        return Err(invalid());
    }
    let query = current
        .iter()
        .map(|message| message["text"].as_str().unwrap_or_default())
        .collect::<Vec<_>>()
        .join(" ");
    tx.commit().await?;
    let hits = crate::app::memory::lab_recall(
        state,
        actor,
        headers,
        record.agent_id,
        record.contact,
        record.contact.and(record.topic_item),
        &clip(&query, 4000),
    )
    .await?;
    // Recall may await external evidence. Reauthorize and compare the entire
    // source, including historical messages and the following Work objective.
    let (mut tx, live_owner) = super::scope(state, actor, headers, "memory_extraction").await?;
    if !crate::app::topic::lock_existing(&mut tx, record.topic_id).await? {
        return Err(crate::app::lab::datasets::cases::missing(headers));
    }
    let (live, live_input) = read(&mut tx, headers, source, live_owner).await?;
    if live != record || live_input != input {
        return Err(ApiError::new(
            axum::http::StatusCode::CONFLICT,
            "Memory extraction source changed.",
        ));
    }
    let (memories, identities) = corpus(hits)?;
    input["existing_memories"] = json!(memories);
    let reference = json!({"source_kind":input["source_kind"],"source_id":source});
    let capture = json!({"captured_at":Utc::now().to_rfc3339(),
        "fidelity":"exact_source_and_top_10_recalled_memories","input_data":input,
        "output":{"operations":[],"relevant_memory_ids":[],"ranked_memory_ids":[]},
        "source_kind":reference["source_kind"],"source_id":source,
        "production_memory_identities":identities,"memory_corpus_count":memories.len()});
    Ok((
        tx,
        Capture {
            name: record.name,
            work: record.work.map(|_| source),
            revision: record.revision,
            reference,
            capture,
        },
    ))
}
