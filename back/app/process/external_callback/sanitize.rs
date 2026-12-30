//! Use a single live size limit for the event journal, output and error message.
//! Diagnostic exports also hide temporary download URLs.
use serde_json::Value;
use sqlx::PgConnection;

use crate::core::{http::ApiError, params};

pub(super) const NAME: &str = "PROCESS_SANITIZE_MAX_BYTES";

pub(in crate::app::process) async fn limit(db: &mut PgConnection) -> Result<usize, ApiError> {
    let stored = params::stored_value_in(db, NAME).await?;
    parse_limit(stored.as_deref())
}

pub(super) fn parse_limit(stored: Option<&str>) -> Result<usize, ApiError> {
    params::normalized_runtime_value(NAME, stored)
        .and_then(|value| value.parse().ok())
        .ok_or_else(ApiError::internal)
}

pub(in crate::app::process) fn clean(value: Value, max_bytes: usize) -> Result<Value, ApiError> {
    super::super::export::sanitize_bounded(value, false, max_bytes)
}

#[cfg(test)]
#[path = "../tests/external_callback/sanitize/mod.rs"]
mod tests;
