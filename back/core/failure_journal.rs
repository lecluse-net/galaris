//! Wire contract for an incident already classified and sanitized by its domain.

use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Deserialize)]
pub struct PreparedFailure {
    pub event: Value,
    pub category: String,
    pub fingerprint: String,
    pub title: String,
    pub trace: PreparedTrace,
    pub has_trace: bool,
}

#[derive(Deserialize)]
pub struct PreparedTrace {
    pub payload: Value,
    pub redacted_fields: Vec<String>,
    pub truncated_fields: Vec<String>,
    pub content_hash: String,
    pub byte_size: i32,
}

#[derive(Serialize)]
pub struct FailureReceipt {
    pub id: String,
    pub inserted: bool,
}
