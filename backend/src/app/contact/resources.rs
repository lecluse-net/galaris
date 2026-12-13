//! Canonical live file projections. Consumers supply the already authorized
//! acting agent; its ownership is mandatory even for global human managers.

use axum::http::StatusCode;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use sqlx::PgConnection;
use uuid::Uuid;

use super::{directory, edits};
use crate::core::http::ApiError;

mod memory;
pub(crate) use memory::{memory_checksums, memory_contains_fact, memory_json};

fn invalid(detail: impl Into<String>) -> ApiError {
    ApiError::new(StatusCode::UNPROCESSABLE_ENTITY, detail)
}

fn omit_nulls(value: &mut Value) {
    match value {
        Value::Object(object) => {
            object.retain(|_, value| !value.is_null());
            object.values_mut().for_each(omit_nulls);
        }
        Value::Array(values) => values.iter_mut().for_each(omit_nulls),
        _ => {}
    }
}

fn payload(record: directory::Contact) -> Result<Value, ApiError> {
    let mut body = serde_json::to_value(record).map_err(|_| ApiError::internal())?;
    omit_nulls(&mut body);
    // serde_json's maps are ordered by key in this application. Use compact
    // UTF-8 bytes to match the Python snapshot, before adding the ETag itself.
    let snapshot = serde_json::to_vec(&body).map_err(|_| ApiError::internal())?;
    body["etag"] = json!(format!("\"{}\"", hex::encode(Sha256::digest(snapshot))));
    Ok(body)
}

pub(crate) async fn read(
    db: &mut PgConnection,
    actor_agent_id: i32,
    contact: Uuid,
) -> Result<Option<Value>, ApiError> {
    directory::get(db, actor_agent_id, contact)
        .await?
        .map(payload)
        .transpose()
}

pub(crate) async fn list(
    db: &mut PgConnection,
    actor_agent_id: i32,
    query: &str,
    limit: i64,
    offset: i64,
) -> Result<Vec<Value>, ApiError> {
    let bounded = limit.clamp(1, 501);
    let mut offset = offset.max(0);
    let mut records = Vec::new();
    while (records.len() as i64) < bounded {
        let requested = (bounded - records.len() as i64).min(500);
        let page = directory::list(db, actor_agent_id, query, requested, offset).await?;
        offset = offset.saturating_add(page.items.len() as i64);
        let has_more = page.has_more && !page.items.is_empty();
        for record in page.items {
            records.push(payload(record)?);
        }
        if !has_more {
            break;
        }
    }
    Ok(records)
}

pub(crate) async fn write(
    db: &mut PgConnection,
    actor_agent_id: i32,
    contact: Uuid,
    bytes: &[u8],
    expected_etag: Option<&str>,
) -> Result<Value, ApiError> {
    if bytes.len() > 1_000_000 {
        return Err(invalid(
            "A contact JSON update must not exceed 1,000,000 bytes.",
        ));
    }
    let desired: serde_json::Map<String, Value> = serde_json::from_slice(bytes)
        .map_err(|_| invalid("A contact update must be a JSON object."))?;
    let expected_etag = expected_etag.filter(|tag| !tag.is_empty()).ok_or_else(|| {
        invalid("expected_etag from file_read or file_info is required for Contact updates.")
    })?;
    edits::lock_directory(db, actor_agent_id).await?;
    edits::lock_contact(db, actor_agent_id, contact).await?;
    let current = read(db, actor_agent_id, contact)
        .await?
        .ok_or_else(edits::missing)?;
    if current["etag"].as_str() != Some(expected_etag) {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            "Contact changed; call file_read before retrying with its current expected_etag.",
        ));
    }
    for (key, value) in &desired {
        if !matches!(key.as_str(), "display_name" | "coordinates")
            && current.get(key) != Some(value)
        {
            return Err(invalid(format!(
                "Contact field {key:?} is read-only or unknown."
            )));
        }
    }
    if !desired.contains_key("display_name") && !desired.contains_key("coordinates") {
        return Err(invalid(
            "Supply display_name or coordinates to update a Contact.",
        ));
    }
    let mut coordinates = desired.get("coordinates").cloned().unwrap_or(Value::Null);
    if let Some(fields) = coordinates.as_object_mut() {
        for (key, value) in current["coordinates"].as_object().into_iter().flatten() {
            if !fields.contains_key(key) {
                fields.insert(key.clone(), value.clone());
            }
        }
    }
    let input = serde_json::from_value(json!({
        "display_name": desired.get("display_name").unwrap_or(&current["display_name"]),
        "coordinates": coordinates,
    }))
    .map_err(|_| invalid("Invalid editable contact data."))?;
    payload(edits::update(db, None, actor_agent_id, contact, input).await?)
}
