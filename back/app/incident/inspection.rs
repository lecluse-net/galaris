//! Use the Incident journal's own read projections. Titles, counters and
//! remediation in a pattern aggregate incidents across unrelated agents.
use super::read;
use chrono::{DateTime, Utc};
use serde::Deserialize;
use serde_json::Value;
use sqlx::PgConnection;
use uuid::Uuid;

#[derive(Clone, Copy, Debug)]
pub enum InspectionError {
    Forbidden,
    InvalidSelection,
    Storage,
}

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

pub async fn authorize_observation(
    db: &mut PgConnection, members: Option<&[i32]>, list: bool, args: &Value, result: &Value,
) -> Result<(), InspectionError> {
    let denied = InspectionError::Forbidden;
    // Ignore diagnostic contents here. Only the returned identities determine access.
    #[derive(Deserialize)]
    struct Identity {
        id: Uuid,
    }
    #[derive(Deserialize)]
    struct Identities {
        items: Vec<Identity>,
    }
    let wire = result.as_str().ok_or(denied)?;
    let ids = if list {
        serde_json::from_str::<Identities>(wire)
            .map_err(|_| denied)?
            .items
            .into_iter()
            .map(|row| row.id)
            .collect()
    } else {
        vec![
            serde_json::from_str::<Identity>(wire)
                .map_err(|_| denied)?
                .id,
        ]
    };
    if !list && serde_json::from_value::<Uuid>(args["incident_id"].clone()).map_err(|_| denied)? != ids[0] {
        return Err(denied);
    }
    let visible = sqlx::query_scalar::<_, Uuid>(
        "SELECT i.id FROM public.failure_incidents i
          WHERE i.id=ANY($1) AND ($2::int[] IS NULL OR i.agent_id=ANY($2))
            AND ($3 OR EXISTS (SELECT FROM public.failure_incident_traces t WHERE t.incident_id=i.id FOR SHARE))
          ORDER BY i.id FOR SHARE OF i",
    ).bind(&ids).bind(members).bind(list).fetch_all(db).await.map_err(|_| InspectionError::Storage)?;
    (visible.len() == ids.len()).then_some(()).ok_or(denied)
}

pub async fn inspect(
    db: &mut PgConnection,
    members: Option<&[i32]>,
    list: bool,
    args: Value,
) -> Result<String, InspectionError> {
    let output = if list {
        let q: List = serde_json::from_value(args).map_err(|_| InspectionError::InvalidSelection)?;
        if q.page < 1
            || q.page_size < 1
            || q.occurred_from
                .zip(q.occurred_until)
                .is_some_and(|(a, b)| a > b)
            || [&q.kind, &q.category, &q.search]
                .into_iter()
                .flatten()
                .any(|value| value.contains('\0'))
        {
            return Err(InspectionError::InvalidSelection);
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
        .map_err(|_| InspectionError::Storage)?;
        serde_json::to_string(&rows)
    } else {
        let q: Selection = serde_json::from_value(args).map_err(|_| InspectionError::InvalidSelection)?;
        let detail = read::detail(db, q.incident_id, members)
            .await
            .map_err(|_| InspectionError::Storage)?
            .ok_or(InspectionError::Forbidden)?;
        serde_json::to_string(&detail)
    }
    .map_err(|_| InspectionError::Storage)?;
    Ok(output)
}
