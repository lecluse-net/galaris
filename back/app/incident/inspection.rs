//! Use the Incident journal's own read projections. Titles, counters and
//! remediation in a pattern aggregate incidents across unrelated agents.
use super::read;
use crate::app::harness::contracts::InferenceError;
use chrono::{DateTime, Utc};
use serde::Deserialize;
use serde_json::Value;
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
        serde_json::to_string(&rows)
    } else {
        let q: Selection = serde_json::from_value(args).map_err(|_| invalid())?;
        let detail = read::detail(db, q.incident_id, members)
            .await
            .map_err(|_| InferenceError::Storage)?
            .ok_or(InferenceError::Forbidden)?;
        serde_json::to_string(&detail)
    }
    .map_err(|_| InferenceError::Storage)?;
    if output.len() > 1_048_576 {
        return Err(InferenceError::Forbidden);
    }
    Ok(output)
}
