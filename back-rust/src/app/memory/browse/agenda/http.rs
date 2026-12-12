//! Memory-owned HTTP agenda. MCP has a different Calendar event projection.
use super::{LIMIT, Source, calendar_match, occurrence, timezone_name};
use crate::{
    app::{
        document,
        documentation::Snapshots,
        memory::{browse::graph_nodes, item_router::authorize_agent, privileges::READ},
    },
    core::{
        http::{ApiError, AppState},
        user::Actor,
    },
};
use axum::{
    Extension, Json, Router,
    extract::{Query, State, rejection::QueryRejection},
    http::{HeaderMap, StatusCode},
    routing::get,
};
use chrono::{DateTime, Datelike, TimeDelta, Utc};
use chrono_tz::Tz;
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashMap, HashSet};
use uuid::Uuid;

#[cfg(test)]
mod tests;

pub(in crate::app::memory) fn routes() -> Router<AppState> {
    Router::new().route("/api/memory/agenda", get(read))
}

#[derive(Deserialize)]
struct Window {
    agent_id: i32,
    start: String,
    end: String,
    include_excerpt: Option<String>,
}

fn invalid() -> ApiError {
    ApiError::new(
        StatusCode::UNPROCESSABLE_ENTITY,
        "Use an ordered timezone-aware window of at most 32 days",
    )
}

fn instant(text: &str) -> Option<DateTime<Utc>> {
    let at = if let Ok(value) = DateTime::parse_from_rfc3339(text) {
        value.to_utc()
    } else if let Ok(value) = DateTime::parse_from_str(text, "%Y-%m-%dT%H:%M%#z") {
        value.to_utc()
    } else {
        let epoch: f64 = text.parse().ok()?;
        if !epoch.is_finite() {
            return None;
        }
        let factor = if epoch.abs() > 20_000_000_000.0 {
            1_000.0
        } else {
            1_000_000.0
        };
        DateTime::from_timestamp_micros((epoch * factor).round() as i64)?
    };
    (1..=9999).contains(&at.year()).then_some(at)
}

#[derive(sqlx::FromRow)]
struct Candidate {
    #[sqlx(flatten)]
    source: Source,
    lock_version: i32,
    needs_proof: bool,
}

async fn read(
    State(state): State<AppState>,
    actor: Actor,
    docs: Option<Extension<Snapshots>>,
    headers: HeaderMap,
    input: Result<Query<Window>, QueryRejection>,
) -> Result<Json<Value>, ApiError> {
    let Query(window) = input.map_err(|_| invalid())?;
    let start = instant(&window.start).ok_or_else(invalid)?;
    let end = instant(&window.end).ok_or_else(invalid)?;
    if end <= start || end - start > TimeDelta::days(32) {
        return Err(invalid());
    }
    let excerpt = match window
        .include_excerpt
        .as_deref()
        .unwrap_or("true")
        .to_ascii_lowercase()
        .as_str()
    {
        "true" | "1" | "t" | "yes" | "on" | "y" => true,
        "false" | "0" | "f" | "no" | "off" | "n" => false,
        _ => {
            return Err(ApiError::new(
                StatusCode::UNPROCESSABLE_ENTITY,
                "Invalid include_excerpt.",
            ));
        }
    };
    let zone = timezone_name().parse::<Tz>().unwrap_or(chrono_tz::UTC);
    let agent = window.agent_id;
    let sql = include_str!("http.sql").replace(
        "/* document rights */",
        &document::agent_graph_references_sql(),
    );
    let mut after = None::<Uuid>;
    let mut items = BTreeMap::new();
    loop {
        let mut db = state.pool.begin().await?;
        authorize_agent(&mut db, &actor, Some(agent), READ, false).await?;
        sqlx::query("SET LOCAL jit = off").execute(&mut *db).await?;
        let candidates = sqlx::query_as::<_, Candidate>(&sql)
            .bind(agent)
            .bind(after)
            .bind(None::<&[Uuid]>)
            .bind(false)
            .fetch_all(&mut *db)
            .await?;
        let done = candidates.len() < 500;
        after = candidates.last().map(|candidate| candidate.source.id);
        let mut selected = Vec::new();
        let mut checks = HashMap::new();
        for (index, candidate) in candidates.into_iter().enumerate() {
            if index % 128 == 0 {
                tokio::task::yield_now().await;
            }
            let row = candidate.source;
            if calendar_match::next_match(&row.temporal, start, end, zone)
                .is_some_and(|at| at < end)
            {
                selected.push(row.id);
                if candidate.needs_proof {
                    checks.insert(row.id, candidate.lock_version);
                }
            }
        }
        if !selected.is_empty() {
            let ids: Vec<_> = checks.keys().copied().collect();
            let (mut current, admitted) =
                graph_nodes(&state, &actor, &headers, docs.as_deref(), db, agent, &ids).await?;
            let allowed: HashSet<_> = admitted.into_iter().collect();
            // Source checks can involve remote I/O. Use a fresh statement
            // for current dates, scope and excerpts before expanding them.
            let rows = sqlx::query_as::<_, Candidate>(&sql)
                .bind(agent)
                .bind(None::<Uuid>)
                .bind(&selected)
                .bind(excerpt)
                .fetch_all(&mut *current)
                .await?;
            current.commit().await?;
            for candidate in rows {
                let mut row = candidate.source;
                if candidate.needs_proof
                    && (!allowed.contains(&row.id)
                        || checks.get(&row.id) != Some(&candidate.lock_version))
                {
                    continue;
                }
                let Some(anchor) = calendar_match::canonical_anchor(&row.temporal) else {
                    continue;
                };
                row.temporal = serde_json::from_str(&anchor).map_err(|_| invalid())?;
                let all_day = row.temporal["hour"].is_null() && row.temporal["minute"].is_null();
                let mut position = start;
                while position < end {
                    let Some(std::cmp::Reverse((lower, id, _, upper))) =
                        occurrence(&row, zone, position, end, 0)
                    else {
                        break;
                    };
                    if items.len() >= LIMIT {
                        return Err(ApiError::new(
                            StatusCode::UNPROCESSABLE_ENTITY,
                            "Too many memory occurrences; request a shorter period",
                        ));
                    }
                    items.insert(
                        (lower, id),
                        json!({
                            "id":id, "memory_id":row.id, "uri":format!("memory://{}",row.id),
                            "title":row.title, "excerpt":row.excerpt, "revision":row.revision,
                            "start":lower, "end":upper, "all_day":all_day, "timezone":zone.name(),
                            "temporal":row.temporal
                        }),
                    );
                    position = upper;
                    if items.len() % 128 == 0 {
                        tokio::task::yield_now().await;
                    }
                }
            }
        } else {
            db.commit().await?;
        }
        if done {
            break;
        }
    }
    Ok(Json(
        json!({"items":items.into_values().collect::<Vec<_>>(), "complete":true}),
    ))
}
