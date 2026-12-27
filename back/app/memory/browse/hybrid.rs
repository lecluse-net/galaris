//! Combine evidence from the same authorized snapshot. Calendar matches are
//! added independently in the final selection, before sorting and pagination.
use super::{
    ApiError, BrowseRequest, HeaderMap, Page, check_media, excerpt, params, ranking, semantic,
    strip,
};
use serde_json::{Value, json};
use sqlx::{Acquire, Postgres, Transaction};
use std::collections::{BTreeMap, BTreeSet};
use uuid::Uuid;

mod signals;

pub(super) struct Recall {
    pub(super) truncated: bool,
    pub(super) degradation: Option<&'static str>,
    pub(super) passages: BTreeMap<Uuid, String>,
}

pub(super) fn lexical_request(input: &BrowseRequest, criteria: &Value) -> (BrowseRequest, Value) {
    let query = strip(&input.query);
    let mut scoped = criteria.clone();
    if scoped["recall_only"] != true && !scoped["target"].is_null() {
        scoped["exclude_temporal"] = json!(true);
    }
    if scoped["recall_only"] != true {
        scoped["target"] = Value::Null;
    }
    scoped["exclude_topic"] = json!(true);
    lexical_prefixes(&mut scoped, query);
    let mut search = input.clone();
    search.limit = criteria["candidate_limit"].as_i64().unwrap_or(i64::MAX);
    search.offset = 0;
    search.sort_by = None;
    (search, scoped)
}

/// Explicit recall and hybrid lexical generation use the same bounded
/// token disjunction and ordered, capitalized name phrases.
pub(super) fn lexical_prefixes(scoped: &mut Value, query: &str) {
    let prefix = excerpt::terms(query)
        .into_iter()
        .take(16)
        .filter(|term| !term.is_empty())
        .map(|term| format!("{term}:*"))
        .collect::<Vec<_>>()
        .join(" | ");
    if !prefix.is_empty() {
        scoped["prefix"] = json!(prefix);
    }
    let phrases = ranking::names(query, true)
        .into_iter()
        .filter(|group| {
            group
                .iter()
                .all(|word| !word.is_empty() && word.chars().all(char::is_alphanumeric))
        })
        .map(|group| format!("({}:*)", group.join(":* <-> ")))
        .collect::<Vec<_>>()
        .join(" | ");
    scoped["entity_prefix"] = json!(phrases);
}

pub(super) async fn recall(
    db: &mut Transaction<'_, Postgres>,
    input: &BrowseRequest,
    criteria: &mut Value,
    mail: bool,
    mut page: Page,
    thematic: Option<(Uuid, f64, Page)>,
    probe: Result<semantic::Probe, &'static str>,
    headers: &HeaderMap,
) -> Result<Recall, ApiError> {
    let query = strip(&input.query);
    check_media(&page.hits, headers)?;
    let mut seeds = signals::Seeds::default();
    seeds.lexical(&page, false);
    let mut topical = BTreeSet::new();
    let topic = thematic
        .as_ref()
        .map(|(topic, affinity, _)| (*topic, *affinity));
    if let Some((_, _, other)) = thematic {
        check_media(&other.hits, headers)?;
        seeds.lexical(&other, true);
        topical.extend(
            other
                .hits
                .iter()
                .filter(|hit| hit.media_decision == 1)
                .map(|hit| hit.id),
        );
        page.total = page.total.max(other.total);
        page.hits.0.extend(other.hits.0);
    }
    // A failed vector query must not poison the lexical path.
    let vectors = match probe {
        Ok(probe) => {
            let mut savepoint = db.begin().await?;
            let mut global = criteria.clone();
            global["topic_context"] = Value::Null;
            let mut result = probe
                .candidates(&mut savepoint, input.agent_id, &global, mail)
                .await;
            let global_count = result.as_ref().map_or(0, Vec::len);
            if let Some((id, _)) = topic
                && let Ok(vectors) = &mut result
            {
                global["topic_context"] = json!(id);
                match probe
                    .candidates(&mut savepoint, input.agent_id, &global, mail)
                    .await
                {
                    Ok(other) => {
                        topical.extend(other.iter().map(|row| row.id));
                        vectors.extend(other);
                    }
                    Err("no_current_semantic_candidates") => {}
                    Err(reason) => result = Err(reason),
                }
            }
            if let Ok(rows) = &result {
                seeds.semantic(&rows[..global_count], false);
                seeds.semantic(&rows[global_count..], true);
            }
            savepoint.rollback().await?;
            result
        }
        Err(reason) => Err(reason),
    };
    let degradation = match &vectors {
        Err(reason) => Some(*reason),
        Ok(items) if items.first().is_some_and(|item| item.partial_index) => {
            Some("semantic_index_partial")
        }
        Ok(_) => None,
    };
    let vectors = vectors.unwrap_or_default();
    let truncated = criteria["candidate_limit"].as_i64().is_some_and(|limit| {
        page.total > limit
            || vectors.iter().map(|v| v.id).collect::<BTreeSet<_>>().len() >= limit as usize
    });
    let mut evidence = BTreeMap::new();
    let mut versions = BTreeMap::new();
    for hit in page
        .hits
        .0
        .into_iter()
        .filter(|hit| hit.media_decision == 1)
    {
        let item = &hit.hit["item"];
        versions.insert(
            hit.id,
            json!({
                "id": hit.id, "revision": item["revision"], "lock_version": item["lock_version"],
                "content_hash": item["content_hash"], "fingerprint": hit.fingerprint,
            }),
        );
        evidence.insert(
            hit.id,
            ranking::Candidate {
                id: hit.id,
                context_bonus: 0.0,
                title: item["title"]
                    .as_str()
                    .ok_or_else(ApiError::internal)?
                    .to_owned(),
                content_hash: item["content_hash"]
                    .as_str()
                    .ok_or_else(ApiError::internal)?
                    .to_owned(),
                lexical_excerpt: hit.hit["excerpt"].as_str().map(str::to_owned),
                lexical_score: hit.hit["score"].as_f64(),
                distance: None,
                passage: None,
                embedding: None,
            },
        );
    }
    let mut passages = BTreeMap::new();
    for vector in vectors {
        let version = json!({
            "id": vector.id, "revision": vector.revision, "lock_version": vector.lock_version,
            "content_hash": vector.content_hash, "fingerprint": vector.fingerprint,
        });
        if versions
            .get(&vector.id)
            .is_some_and(|lexical| *lexical != version)
        {
            continue;
        }
        versions.insert(vector.id, version);
        let row = evidence
            .entry(vector.id)
            .or_insert_with(|| ranking::Candidate {
                id: vector.id,
                context_bonus: 0.0,
                title: vector.title,
                content_hash: vector.content_hash,
                lexical_excerpt: None,
                lexical_score: None,
                distance: None,
                passage: None,
                embedding: None,
            });
        row.distance = Some(vector.distance);
        row.embedding = Some(vector.embedding);
        if let Some(passage) = vector.passages.into_iter().next() {
            if row.lexical_excerpt.is_none() {
                passages.insert(vector.id, passage.text.chars().take(800).collect());
            }
            row.passage = Some(passage.text);
        }
    }
    let names = [
        "MEMORY_RECALL_SEMANTIC_WEIGHT",
        "MEMORY_RECALL_LEXICAL_WEIGHT",
        "MEMORY_RECALL_DIVERSITY_LAMBDA",
        "MEMORY_RECALL_TOPIC_WEIGHT",
        "MEMORY_RECALL_GRAPH_WEIGHT",
        "MEMORY_RECALL_AUTHORITY_WEIGHT",
        "MEMORY_RECALL_FRESHNESS_WEIGHT",
        "MEMORY_RECALL_CENTRALITY_WEIGHT",
        "MEMORY_RECALL_SUGGESTED_LINK_WEIGHT",
    ];
    let stored = params::stored_values_in(&mut **db, &names).await?;
    let weight = |name| {
        params::normalized_runtime_value(name, stored.get(name).and_then(Option::as_deref))
            .and_then(|v| v.parse::<f64>().ok())
            .ok_or_else(ApiError::internal)
    };
    let weights = (weight(names[0])?, weight(names[1])?, weight(names[2])?);
    if evidence.len() > 1 {
        let mut total = weights.0 + weights.1;
        for &name in &names[3..8] {
            total += weight(name)?;
        }
        if total > 0.0
            && let Some((_, affinity)) = topic
        {
            let bonus = weight(names[3])? / total * affinity;
            for id in topical {
                if let Some(candidate) = evidence.get_mut(&id) {
                    candidate.context_bonus = bonus;
                }
            }
        }
        if total > 0.0 {
            signals::apply(
                db,
                input.agent_id,
                criteria,
                mail,
                seeds.ordered(&versions),
                &mut evidence,
                signals::Weights {
                    graph: weight(names[4])? / total,
                    authority: weight(names[5])? / total,
                    freshness: weight(names[6])? / total,
                    centrality: weight(names[7])? / total,
                    suggested: weight(names[8])?,
                },
            )
            .await?;
        }
    }
    let query = query.to_owned();
    let evidence_count = evidence.len();
    let ranked = tokio::task::spawn_blocking(move || {
        ranking::rank(
            &query,
            evidence.into_values().collect(),
            weights.0,
            weights.1,
            weights.2,
            evidence_count,
        )
    })
    .await
    .map_err(|_| ApiError::internal())?;
    let count = ranked.len();
    let mut snapshots = Vec::with_capacity(count);
    for (index, (id, _)) in ranked.into_iter().enumerate() {
        let mut version = versions.remove(&id).ok_or_else(ApiError::internal)?;
        version["score"] = json!(count - index);
        snapshots.push(version);
    }
    criteria["ranked"] = Value::Array(snapshots);
    Ok(Recall {
        truncated,
        degradation,
        passages,
    })
}
