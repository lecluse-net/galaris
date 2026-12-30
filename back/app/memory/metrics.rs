//! Process-local recall diagnostics. Only bounded operational dimensions
//! enter the registry. No agent, source, caller, or query is retained.
use super::browse::RecallKind;
use crate::core::{
    http::{ApiError, AppState},
    user::Actor,
};
use axum::{Json, Router, extract::State, routing::get};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, VecDeque},
    sync::Mutex,
    time::Instant,
};

#[cfg(test)]
#[path = "tests/metrics/mod.rs"]
mod tests;

pub(super) fn routes() -> Router<AppState> {
    Router::new().route("/api/memory/metrics", get(read))
}

const WINDOW: usize = 10_000;
type Registry = BTreeMap<Labels, Series>;
static RECALL: Mutex<Registry> = Mutex::new(BTreeMap::new());

#[derive(PartialEq, Eq, PartialOrd, Ord, Clone, Copy)]
struct Labels {
    kind: RecallKind,
    reason: Option<&'static str>,
    hybrid: bool,
}

impl Labels {
    fn json(self) -> Value {
        json!({
            "kind":match self.kind { RecallKind::Internal => "internal", RecallKind::Lab => "lab" },
            "mode":if self.hybrid {"hybrid"} else {"lexical"},
            "degraded":self.reason.is_some().to_string(),
            "degradation_reason":self.reason.unwrap_or("none"),
        })
    }
}

#[derive(Default, Clone)]
struct Series {
    total: u64,
    samples: VecDeque<(f64, usize)>,
}

impl Series {
    fn push(&mut self, seconds: f64, count: usize) {
        self.total = self.total.saturating_add(1);
        if self.samples.len() == WINDOW {
            self.samples.pop_front();
        }
        self.samples.push_back((seconds, count));
    }
}

pub(super) fn observe(
    started: Instant,
    count: usize,
    hybrid: bool,
    reason: Option<&'static str>,
    kind: RecallKind,
) {
    let elapsed = started.elapsed().as_secs_f64();
    let mut registry = RECALL.lock().unwrap_or_else(|e| e.into_inner());
    registry
        .entry(Labels {
            kind,
            reason,
            hybrid,
        })
        .or_default()
        .push(elapsed, count);
}

fn snapshot(registry: &Registry) -> Value {
    // Python sorts each series by its label names and then their wire values.
    // In particular "degradation_reason" precedes "kind", and a successful
    // recall sorts under "none" rather than before every degraded series.
    let mut ordered: Vec<_> = registry.iter().collect();
    ordered.sort_unstable_by_key(|(labels, _)| {
        (
            labels.reason.unwrap_or("none"),
            labels.reason.is_some(),
            labels.kind,
            !labels.hybrid,
        )
    });
    let mut counters = Vec::new();
    let mut histograms = Vec::new();
    for (labels, series) in &ordered {
        counters.push(json!({"name":"memory_recall_total","labels":labels.json(),"value":series.total as f64}));
    }
    for name in [
        "memory_recall_duration_seconds",
        "memory_recall_result_count",
    ] {
        for (labels, series) in &ordered {
            let mut values: Vec<_> = series
                .samples
                .iter()
                .map(|&(elapsed, count)| {
                    if name == "memory_recall_duration_seconds" {
                        elapsed
                    } else {
                        count as f64
                    }
                })
                .collect();
            let sum = values.iter().sum::<f64>();
            values.sort_unstable_by(f64::total_cmp);
            let p95 = (95 * values.len()).div_ceil(100).saturating_sub(1);
            histograms.push(
                json!({"name":name,"labels":labels.json(),"count":values.len(),
                "sum":sum,"min":values.first(),"max":values.last(),"p95":values.get(p95)}),
            );
        }
    }
    json!({"counters":counters,"histograms":histograms})
}

async fn read(State(state): State<AppState>, actor: Actor) -> Result<Json<Value>, ApiError> {
    let mut db = state.pool.begin().await?;
    super::access::authorize_agent(&mut db, &actor, None, super::privileges::READ, false)
        .await?;
    db.commit().await?;
    // Keep sorting off the request executor and outside the writer lock.
    let values = tokio::task::spawn_blocking(|| {
        let copy = RECALL.lock().unwrap_or_else(|e| e.into_inner()).clone();
        snapshot(&copy)
    })
    .await
    .map_err(|_| ApiError::internal())?;
    Ok(Json(values))
}
