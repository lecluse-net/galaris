//! Read-only evidence for reconciliation. Only the caller writes generated links.
use std::collections::{BTreeMap, BTreeSet};

use serde_json::json;
use sqlx::{Acquire, Postgres, Transaction};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use super::Suggestion;
use crate::{app::llm::configured_embeddings, core::params::crypto::Encryption};

const MAX_CHUNKS: i64 = 10_000;
const PER_KIND: usize = 100;
type Chunk = (Uuid, Option<i32>, Vec<u8>);
type Memberships = BTreeMap<Uuid, BTreeSet<Uuid>>;
type Vector = Vec<f64>;

pub(super) async fn suggestions(
    tx: &mut Transaction<'_, Postgres>,
    encryption: Option<&Encryption>,
) -> Result<Option<Vec<Suggestion>>, sqlx::Error> {
    let mut lookup = tx.begin().await?;
    let key = match configured_embeddings::current(&mut lookup).await {
        Ok(model) => {
            lookup.commit().await?;
            let Some(model) = model else { return Ok(None) };
            // Python initializes encryption for non-empty provider keys.
            // Keep existing suggestions if that service is unavailable.
            if encryption.is_none() && model.has_api_key() {
                return Ok(None);
            }
            model.key()
        }
        Err(_) => {
            lookup.rollback().await?;
            return Ok(None);
        }
    };
    // Serialize before loading vectors. A cancelled request must not leave a
    // second full index queued behind a still-running CPU task.
    static WORKER: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
    let permit = WORKER.lock().await;
    let rows = sqlx::query_as::<_, Chunk>(
        "SELECT m.id,m.owner_agent_id,public.vector_send(c.embedding)
         FROM public.memory_items m JOIN public.memory_embedding_chunks c ON c.item_id=m.id
         WHERE m.deleted_at IS NULL AND c.model_key=$1
           AND c.source_fingerprint=m.semantic_fingerprint
           AND ((m.source_managed AND m.managed_source_kind='topic'
                 AND m.owner_agent_id IS NULL AND m.owner_user_id IS NULL)
             OR (NOT m.source_managed AND m.node_kind='memory' AND m.owner_agent_id IS NOT NULL))
         ORDER BY m.id,c.chunk_index LIMIT $2",
    )
    .bind(&key)
    .bind(MAX_CHUNKS)
    .fetch_all(&mut **tx)
    .await?;
    if !rows.iter().any(|row| row.1.is_none()) {
        return Ok(None);
    }
    let mut ids: Vec<_> = rows.iter().map(|row| row.0).collect();
    ids.dedup();
    let mut links = Memberships::new();
    for (topic, memory) in sqlx::query_as::<_, (Uuid, Uuid)>(
        "SELECT source_item_id,target_item_id FROM public.memory_links
         WHERE deleted_at IS NULL AND NOT suggested AND relation_type='topic_contains'
           AND source_item_id=ANY($1) AND target_item_id=ANY($1)",
    )
    .bind(ids)
    .fetch_all(&mut **tx)
    .await?
    {
        links.entry(topic).or_default().insert(memory);
    }
    let cancel = CancellationToken::new();
    let _guard = cancel.clone().drop_guard();
    tokio::task::spawn_blocking(move || {
        let _permit = permit;
        compute(rows, links, &key, &cancel)
    })
    .await
    .map_err(|error| sqlx::Error::Protocol(error.to_string()))
}

fn normalized(mut vector: Vector) -> Option<Vector> {
    let norm = vector.iter().map(|x| x * x).sum::<f64>().sqrt();
    if norm <= 0.0 || !norm.is_finite() {
        return None;
    }
    for value in &mut vector {
        *value /= norm;
    }
    Some(vector)
}

fn mean(chunks: &[Chunk]) -> Option<Vector> {
    let mut sum = Vector::new();
    let mut count = 0;
    for (_, _, bytes) in chunks {
        // pgvector vector_send has a 4-byte header and network-order float32s.
        let values = bytes[4..].chunks_exact(4).map(|part| {
            f64::from(f32::from_be_bytes(
                part.try_into().expect("four-byte chunk"),
            ))
        });
        let Some(vector) = normalized(values.collect()) else {
            continue;
        };
        if sum.is_empty() {
            sum.resize(vector.len(), 0.0);
        }
        if vector.len() == sum.len() {
            for (value, delta) in sum.iter_mut().zip(vector) {
                *value += delta;
            }
            count += 1;
        }
    }
    for value in &mut sum {
        *value /= f64::from(count);
    }
    normalized(sum)
}

fn similarity(a: &[f64], b: &[f64]) -> f64 {
    if a.len() != b.len() {
        return -1.0;
    }
    a.iter()
        .zip(b)
        .map(|(x, y)| x * y)
        .sum::<f64>()
        .clamp(-1.0, 1.0)
}

// Keep the best 100 while scanning pairs, without allocating every candidate.
type Rank = (f64, Uuid, Uuid, Uuid);
#[derive(Default)]
struct Best(Vec<(Rank, Suggestion)>);

impl Best {
    fn offer(&mut self, rank: Rank, make: impl FnOnce() -> Suggestion) {
        if self.0.len() == PER_KIND && rank >= self.0[PER_KIND - 1].0 {
            return;
        }
        let position = self.0.partition_point(|(key, _)| *key < rank);
        self.0.insert(position, (rank, make()));
        self.0.truncate(PER_KIND);
    }
}

fn compute(
    rows: Vec<Chunk>,
    links: Memberships,
    key: &str,
    cancel: &CancellationToken,
) -> Option<Vec<Suggestion>> {
    let mut topics = BTreeMap::new();
    let mut memories = BTreeMap::new();
    for chunks in rows.chunk_by(|a, b| a.0 == b.0) {
        if cancel.is_cancelled() {
            return None;
        }
        let Some(vector) = mean(chunks) else { continue };
        let (id, owner, _) = &chunks[0];
        if let Some(owner) = owner {
            memories.insert(*id, (*owner, vector));
        } else {
            topics.insert(*id, vector);
        }
    }
    drop(rows);
    if topics.is_empty() {
        return None;
    }

    let suggestion = |source, target, relation: &str, kind: &str, score: f64, confidence: f64| {
        Suggestion {
            source_item_id: source,
            target_item_id: target,
            relation_type: relation.into(),
            confidence: confidence.clamp(0.0, 1.0),
            metadata: json!({"generated_by":"topic_maintenance","suggestion_version":1,
                "suggestion_kind":kind,"model_key":key,"similarity":(score * 1e8).round_ties_even() / 1e8}),
        }
    };
    let mut orphans = Best::default();
    let mut anomalies = Best::default();
    let mut merges = Best::default();
    let mut splits = Best::default();
    let mut attached = BTreeSet::new();
    for (&topic, vector) in &topics {
        if cancel.is_cancelled() {
            return None;
        }
        for (&other, right) in
            topics.range((std::ops::Bound::Excluded(topic), std::ops::Bound::Unbounded))
        {
            let score = similarity(vector, right);
            if score >= 0.90 {
                merges.offer((-score, topic, other, Uuid::nil()), || {
                    suggestion(
                        topic,
                        other,
                        "topic_merge_candidate",
                        "topic_merge",
                        score,
                        score,
                    )
                });
            }
        }
    }
    // A manual topic_contains edge may originate from an indexed memory.
    // It still groups its members, but only a real Topic can be an outlier's source.
    for (topic, members) in links {
        let vector = topics.get(&topic);
        if vector.is_none() && !memories.contains_key(&topic) {
            continue;
        }
        let mut owners: BTreeMap<i32, Vec<Uuid>> = BTreeMap::new();
        for id in members {
            let Some((owner, memory)) = memories.get(&id) else {
                continue;
            };
            attached.insert(id);
            owners.entry(*owner).or_default().push(id);
            let Some(vector) = vector else { continue };
            let score = similarity(vector, memory);
            if score <= 0.20 {
                anomalies.offer((score, topic, id, Uuid::nil()), || {
                    suggestion(
                        topic,
                        id,
                        "topic_membership_anomaly",
                        "membership_outlier",
                        score,
                        (1.0 - score) / 2.0,
                    )
                });
            }
        }
        for (owner, members) in owners {
            if members.len() < 4 {
                continue;
            }
            let compare = |a: Uuid, b: Uuid| similarity(&memories[&a].1, &memories[&b].1);
            let groups = components(members, compare, cancel)?;
            for (index, left) in groups.iter().enumerate() {
                'pair: for right in &groups[index + 1..] {
                    let mut score: f64 = -1.0;
                    for &a in left {
                        if cancel.is_cancelled() {
                            return None;
                        }
                        for &b in right {
                            score = score.max(compare(a, b));
                            if score > 0.35 {
                                continue 'pair;
                            }
                        }
                    }
                    splits.offer((score, topic, left[0], right[0]), || {
                        let mut item = suggestion(
                            left[0],
                            right[0],
                            "topic_split_candidate",
                            "topic_split",
                            score,
                            1.0 - score.max(0.0),
                        );
                        item.metadata["topic_item_id"] = json!(topic);
                        item.metadata["owner_agent_id"] = json!(owner);
                        item.metadata["first_group"] = json!(&left[..left.len().min(20)]);
                        item.metadata["second_group"] = json!(&right[..right.len().min(20)]);
                        item
                    });
                }
            }
        }
    }
    for (id, (_, vector)) in memories {
        if cancel.is_cancelled() {
            return None;
        }
        if attached.contains(&id) {
            continue;
        }
        let (score, topic) = topics
            .iter()
            .map(|(&topic, v)| (similarity(&vector, v), topic))
            .max_by(|a, b| a.partial_cmp(b).expect("finite scores"))?;
        if score >= 0.55 {
            orphans.offer((-score, topic, id, Uuid::nil()), || {
                suggestion(
                    topic,
                    id,
                    "topic_membership_candidate",
                    "orphan_membership",
                    score,
                    score,
                )
            });
        }
    }
    Some(
        [orphans, anomalies, merges, splits]
            .into_iter()
            .flat_map(|best| best.0.into_iter().map(|(_, item)| item))
            .collect(),
    )
}

// A bridge between two distant members is enough to connect their groups.
// Members arrive in UUID order, so the first member represents each group.
fn components(
    mut remaining: Vec<Uuid>,
    compare: impl Fn(Uuid, Uuid) -> f64,
    cancel: &CancellationToken,
) -> Option<Vec<Vec<Uuid>>> {
    remaining.reverse();
    let mut groups = Vec::new();
    while let Some(seed) = remaining.pop() {
        let mut group = vec![seed];
        let mut index = 0;
        while index < group.len() && !remaining.is_empty() {
            if cancel.is_cancelled() {
                return None;
            }
            let id = group[index];
            remaining.retain(|&candidate| {
                if compare(id, candidate) >= 0.75 {
                    group.push(candidate);
                    false
                } else {
                    true
                }
            });
            index += 1;
        }
        if group.len() >= 2 {
            group.sort_unstable();
            groups.push(group);
        }
    }
    Some(groups)
}

#[cfg(test)]
mod tests;
