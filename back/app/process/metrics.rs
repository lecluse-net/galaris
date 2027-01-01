//! Process-local operational metrics, separate from persisted per-run LLM costs.
use std::{
    collections::{BTreeMap, VecDeque},
    sync::{LazyLock, Mutex, MutexGuard},
};

use axum::{
    Json, Router,
    extract::State,
    http::{HeaderMap, StatusCode},
    routing::get,
};
use chrono::{DateTime, Utc};
use serde_json::{Value, json};

use crate::core::{
    http::{ApiError, AppState},
    user::Actor,
};

const READ: &[&str] = &["PROCESS_READ", "PROCESS_EDIT", "PROCESS_ADMIN"];
const WINDOW: usize = 10_000;

type Key = (&'static str, BTreeMap<&'static str, String>);

#[derive(Default)]
struct Metrics {
    counters: BTreeMap<Key, u64>,
    histograms: BTreeMap<Key, VecDeque<f64>>,
}

impl Metrics {
    fn increment(&mut self, key: Key) {
        *self.counters.entry(key).or_default() += 1;
    }

    fn observe(&mut self, key: Key, seconds: f64) {
        let values = self.histograms.entry(key).or_default();
        if values.len() == WINDOW {
            values.pop_front();
        }
        values.push_back(seconds.max(0.0));
    }

    fn snapshot(&self) -> Value {
        let counters: Vec<_> = self.counters.iter().map(|((name, labels), value)| {
            json!({"name": name, "labels": labels, "value": *value as f64})
        }).collect();
        let histograms: Vec<_> = self
            .histograms
            .iter()
            .map(|((name, labels), values)| {
                json!({
                    "name": name, "labels": labels, "count": values.len(),
                    "sum": values.iter().sum::<f64>(),
                    "min": values.iter().copied().reduce(f64::min),
                    "max": values.iter().copied().reduce(f64::max),
                })
            })
            .collect();
        json!({"counters": counters, "histograms": histograms})
    }
}

fn metrics() -> MutexGuard<'static, Metrics> {
    static REGISTRY: LazyLock<Mutex<Metrics>> = LazyLock::new(Mutex::default);
    REGISTRY.lock().unwrap_or_else(|error| error.into_inner())
}

fn key(name: &'static str, labels: &[(&'static str, &str)]) -> Key {
    (
        name,
        labels.iter().map(|&(k, v)| (k, v.to_owned())).collect(),
    )
}

pub(super) fn start_job_lag(seconds: f64) {
    metrics().observe(key("process_start_job_lag_seconds", &[]), seconds);
}

pub(super) fn start_latency(engine: &str, seconds: f64) {
    metrics().observe(
        key("process_start_latency_seconds", &[("engine", engine)]),
        seconds,
    );
}

pub(super) fn start_timeout(engine: &str) {
    metrics().increment(key("process_start_timeouts_total", &[("engine", engine)]));
}

pub(super) fn start_retry(workflow: &str) {
    metrics().increment(key(
        "process_start_retries_total",
        &[("process_code", workflow)],
    ));
}

pub(super) fn run_failed(workflow: &str, engine: &str, error_code: &str) {
    metrics().increment(key(
        "process_runs_failed_total",
        &[
            ("process_code", workflow),
            ("engine", engine),
            ("error_code", error_code),
        ],
    ));
}

pub(super) fn run_started(workflow: &str, engine: &str) {
    metrics().increment(key(
        "process_runs_started_total",
        &[("process_code", workflow), ("engine", engine)],
    ));
}

pub(super) fn refresh_failure(engine: &str, error_code: &str) {
    metrics().increment(key(
        "process_refresh_failures_total",
        &[("engine", engine), ("error_code", error_code)],
    ));
}

pub(super) fn cancel_request(engine: &str) {
    metrics().increment(key("process_cancel_requests_total", &[("engine", engine)]));
}

pub(super) fn retry_request(engine: &str) {
    metrics().increment(key("process_retry_requests_total", &[("engine", engine)]));
}

pub(super) fn callback_auth_failure(engine: &str) {
    metrics().increment(key(
        "process_callback_auth_failures_total",
        &[("engine", engine)],
    ));
}

pub(super) fn callback_duplicate(engine: &str) {
    metrics().increment(key(
        "process_callback_duplicates_total",
        &[("engine", engine)],
    ));
}

pub(super) fn callback(engine: &str, status: &str, occurred_at: Option<DateTime<Utc>>) {
    let mut registry = metrics();
    registry.increment(key(
        "process_callbacks_total",
        &[("engine", engine), ("status", status)],
    ));
    if let Some(at) = occurred_at {
        registry.observe(
            key("process_callback_delivery_seconds", &[("engine", engine)]),
            (Utc::now() - at).as_seconds_f64(),
        );
    }
}

pub(super) fn run_duration(process_code: &str, seconds: f64) {
    metrics().observe(
        key(
            "process_run_duration_seconds",
            &[("process_code", process_code)],
        ),
        seconds,
    );
}

pub(super) fn routes() -> Router<AppState> {
    Router::new().route("/api/processes/metrics", get(read))
}

async fn read(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
) -> Result<Json<Value>, ApiError> {
    let mut tx = state
        .pool
        .begin_with("BEGIN ISOLATION LEVEL REPEATABLE READ, READ ONLY")
        .await?;
    let (global, _) = super::run_access::Grants::require(&mut tx, &actor, &headers, READ)
        .await?
        .management();
    if !global {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "Global Agent management is required",
        ));
    }
    tx.commit().await?;
    Ok(Json(metrics().snapshot()))
}

#[cfg(all(test, galaris_server))]
#[path = "tests/metrics/mod.rs"]
mod tests;
