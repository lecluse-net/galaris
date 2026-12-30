//! Secondary evidence for public recall. Candidate membership remains controlled
//! by lexical/vector retrieval and the final admission of the ranked snapshots.
use std::collections::BTreeMap;

use chrono::{DateTime, Utc};
use serde_json::{Value, json};
use sqlx::PgConnection;
use uuid::Uuid;

use super::super::{chronology::dates, selection_statement};
use super::{ApiError, Page, ranking::Candidate, semantic};

#[cfg(test)]
#[path = "../../tests/browse/hybrid/signals/mod.rs"]
mod tests;

#[derive(Default)]
pub(super) struct Seeds(BTreeMap<Uuid, f64>);

impl Seeds {
    fn add(&mut self, values: impl Iterator<Item = (Uuid, f64)>, thematic: bool) {
        let weight = if thematic { 1.25 } else { 1.0 };
        for (index, (id, value)) in values.enumerate() {
            *self.0.entry(id).or_default() += weight * value.clamp(0.0, 1.0) / (61 + index) as f64;
        }
    }

    pub(super) fn lexical(&mut self, page: &Page, thematic: bool) {
        let entries: Vec<_> = page
            .hits
            .iter()
            .filter(|hit| hit.media_decision == 1)
            .filter_map(|hit| Some((hit.id, hit.hit["score"].as_f64()?)))
            .collect();
        let low = entries
            .iter()
            .map(|(_, score)| *score)
            .fold(f64::INFINITY, f64::min);
        let high = entries
            .iter()
            .map(|(_, score)| *score)
            .fold(f64::NEG_INFINITY, f64::max);
        self.add(
            entries.into_iter().map(|(id, score)| {
                (
                    id,
                    if high > low {
                        (score - low) / (high - low)
                    } else {
                        1.0
                    },
                )
            }),
            thematic,
        );
    }

    pub(super) fn semantic(&mut self, rows: &[semantic::Candidate], thematic: bool) {
        self.add(rows.iter().map(|v| (v.id, 1.0 - v.distance)), thematic);
    }

    pub(super) fn ordered(self, versions: &BTreeMap<Uuid, Value>) -> Value {
        let mut seeds: Vec<_> = self.0.into_iter().collect();
        seeds.sort_by(|(a, left), (b, right)| right.total_cmp(left).then(a.cmp(b)));
        Value::Array(
            seeds
                .into_iter()
                .enumerate()
                .filter_map(|(index, (id, _))| {
                    let mut item = versions.get(&id)?.clone();
                    item["seed"] = json!(index);
                    Some(item)
                })
                .collect(),
        )
    }
}

#[derive(sqlx::FromRow)]
struct Signal {
    id: Uuid,
    changed_at: DateTime<Utc>,
    confirmed: f64,
    suggested: f64,
    authority: f64,
    centrality: f64,
}

pub(super) struct Weights {
    pub graph: f64,
    pub authority: f64,
    pub freshness: f64,
    pub centrality: f64,
    pub suggested: f64,
}

pub(super) async fn apply(
    db: &mut PgConnection,
    agent: i32,
    criteria: &Value,
    mail: bool,
    snapshots: Value,
    evidence: &mut BTreeMap<Uuid, Candidate>,
    weights: Weights,
) -> Result<(), ApiError> {
    if evidence.len() < 2 {
        return Ok(());
    }
    let mut scoped = semantic::scope(criteria);
    scoped["topic_context"] = Value::Null;
    let template = include_str!("signals.sql");
    let sql = if criteria["private_files"] == true {
        selection_statement(&super::super::file_search::private_template(template))
    } else {
        selection_statement(template)
    };
    let signals = sqlx::query_as::<_, Signal>(sqlx::AssertSqlSafe(sql.as_str()))
        .bind(agent)
        .bind(&scoped)
        .bind(snapshots)
        .bind(criteria["candidate_limit"].as_i64())
        .bind(mail)
        .bind(None::<&[Uuid]>)
        .bind(json!([]))
        .bind(json!([]))
        .fetch_all(db)
        .await?;
    let now = Utc::now();
    for row in signals {
        if let Some(item) = evidence.get_mut(&row.id) {
            item.context_bonus += weights.graph
                * row.confirmed.max(weights.suggested * row.suggested)
                + weights.authority * row.authority
                + weights.centrality * row.centrality
                + weights.freshness * dates::freshness(&item.title, row.changed_at, now);
        }
    }
    Ok(())
}
