//! Use the Incident journal's own read projections. Titles, counters and
//! remediation in a pattern aggregate incidents across unrelated agents.
use super::read;
use crate::app::harness::contracts::InferenceError;
use chrono::{DateTime, Utc};
use serde::Deserialize;
use serde_json::{Value, json};
use sqlx::PgConnection;
use uuid::Uuid;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Selection {
    incident_id: Uuid,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct List {
    #[serde(default = "first")]
    page: i64,
    #[serde(default = "size")]
    page_size: i64,
    occurred_from: Option<DateTime<Utc>>,
    occurred_until: Option<DateTime<Utc>>,
    kind: Option<String>,
    category: Option<String>,
    recovered: Option<bool>,
    search: Option<String>,
}

fn first() -> i64 {
    1
}
fn size() -> i64 {
    50
}

fn hide_aggregates(value: &mut Value) -> Result<(), InferenceError> {
    let fields = value.as_object_mut().ok_or(InferenceError::Storage)?;
    for key in ["pattern", "pattern_status", "pattern_occurrence_count"] {
        fields.remove(key);
    }
    Ok(())
}

pub(crate) async fn inspect(
    db: &mut PgConnection,
    members: Option<&[i32]>,
    list: bool,
    args: Value,
) -> Result<String, InferenceError> {
    let invalid = || InferenceError::InvalidRequest("Invalid incident selection.");
    let output = if list {
        let q: List = serde_json::from_value(args).map_err(|_| invalid())?;
        if q.page < 1
            || !(1..=500).contains(&q.page_size)
            || q.occurred_from
                .zip(q.occurred_until)
                .is_some_and(|(a, b)| a > b)
            || [(&q.kind, 20), (&q.category, 60), (&q.search, 300)]
                .into_iter()
                .any(|(s, n)| {
                    s.as_ref()
                        .is_some_and(|v| v.chars().count() > n || v.contains('\0'))
                })
        {
            return Err(invalid());
        }
        let rows = read::incidents(
            db,
            q.page,
            q.page_size,
            read::Filters {
                kind: q.kind.as_deref(),
                category: q.category.as_deref(),
                search: q.search.as_deref(),
                recovered: q.recovered,
                agent_ids: members,
                occurred_from: q.occurred_from,
                occurred_until: q.occurred_until,
            },
        )
        .await
        .map_err(|_| InferenceError::Storage)?;
        let mut page = json!(rows);
        if members.is_some() {
            for row in page["items"]
                .as_array_mut()
                .ok_or(InferenceError::Storage)?
            {
                hide_aggregates(row)?;
            }
        }
        page
    } else {
        let q: Selection = serde_json::from_value(args).map_err(|_| invalid())?;
        let detail = read::detail(db, q.incident_id, members)
            .await
            .map_err(|_| InferenceError::Storage)?
            .ok_or(InferenceError::Forbidden)?;
        let mut body = json!(detail);
        if members.is_some() {
            hide_aggregates(&mut body)?;
        }
        body
    }
    .to_string();
    if output.len() > 1_048_576 {
        return Err(InferenceError::Forbidden);
    }
    Ok(output)
}
