//! Project summary pages in PostgreSQL so the Rust worker never fetches the
//! omitted configurations, captures and result payloads. Keep the same date
//! and number serialization as the full HTTP records.
use chrono::{DateTime, Utc};
use serde::Serialize;
use sqlx::FromRow;
use uuid::Uuid;

#[derive(Serialize, FromRow)]
pub(super) struct Dataset {
    id: Uuid,
    revision: i32,
    name: String,
    #[serde(serialize_with = "crate::core::http::timestamp")]
    created_at: DateTime<Utc>,
}

#[derive(Serialize, FromRow)]
pub(super) struct Case {
    #[serde(flatten)]
    #[sqlx(flatten)]
    item: Dataset,
    readiness: String,
    enabled: bool,
}

#[derive(Serialize, FromRow)]
pub(super) struct Campaign {
    id: Uuid,
    status: String,
    #[serde(serialize_with = "crate::core::http::timestamp")]
    created_at: DateTime<Utc>,
}

#[derive(Serialize, FromRow)]
pub(super) struct Run {
    #[serde(flatten)]
    #[sqlx(flatten)]
    item: Campaign,
    score_percent: Option<f64>,
}

#[derive(Serialize, FromRow)]
pub(super) struct ResultRow {
    id: Uuid,
    repetition: i32,
    verdict: Option<String>,
    score_percent: Option<f64>,
    #[serde(serialize_with = "crate::core::http::timestamp")]
    created_at: DateTime<Utc>,
}

#[cfg(test)]
include!("../../tests/datasets/mcp/summary/cases.rs");
