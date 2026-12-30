//! Saved BPMN revisions are visible under the current definition's read policy.
//! Read the policy, page and comparison target from one consistent snapshot.

use std::collections::BTreeMap;

use axum::{
    Json, Router,
    extract::{Path, Query, State, rejection::QueryRejection},
    http::{HeaderMap, StatusCode},
    routing::get,
};
use chrono::{DateTime, SecondsFormat, Utc};
use serde::Deserialize;
use serde_json::{Value, json};
use sqlx::FromRow;

use super::definition_store::{self, Definition};
use crate::core::{
    http::{ApiError, AppState, query_flag},
    user::Actor,
};

pub(super) fn routes() -> Router<AppState> {
    Router::new()
        .route(
            "/api/processes/internal/definitions/{code}/history",
            get(history),
        )
        .route(
            "/api/processes/internal/definitions/{code}/history/{revision}",
            get(detail),
        )
}

#[derive(Deserialize)]
struct Page {
    page: Option<i64>,
    page_size: Option<i64>,
    exclude_current: Option<String>,
}

#[derive(FromRow, Deserialize)]
struct Revision {
    revision: i32,
    created_at: DateTime<Utc>,
    author_agent_id: Option<i32>,
}

impl Revision {
    fn metadata(self) -> Value {
        let precision = if self.created_at.timestamp_subsec_micros() == 0 {
            SecondsFormat::Secs
        } else {
            SecondsFormat::Micros
        };
        json!({"revision": self.revision,
            "created_at": self.created_at.to_rfc3339_opts(precision, false),
            "author_agent_id": self.author_agent_id})
    }
}

async fn history(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path(code): Path<String>,
    query: Result<Query<Page>, QueryRejection>,
) -> Result<Json<Value>, ApiError> {
    let invalid = || {
        ApiError::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            "Invalid revision pagination",
        )
    };
    let Query(page) = query.map_err(|_| invalid())?;
    let number = page.page.unwrap_or(1);
    let limit = page.page_size.unwrap_or(50);
    if number < 1 || limit < 1 {
        return Err(invalid());
    }
    let offset = (number - 1).checked_mul(limit).ok_or_else(invalid)?;
    let exclude = query_flag(page.exclude_current.as_deref())?.unwrap_or(false);
    let (mut tx, scope) = definition_store::snapshot(&state, &actor, &headers).await?;
    let definition = Definition::read(&mut tx, &code, &actor, scope).await?;
    let result = definition.history(&mut tx, exclude, limit, offset).await?;
    tx.commit().await?;
    Ok(Json(result))
}

impl Definition {
    async fn history(
        &self,
        db: &mut sqlx::PgConnection,
        exclude: bool,
        limit: i64,
        offset: i64,
    ) -> Result<Value, sqlx::Error> {
        let (total, sqlx::types::Json(rows)): (i64, sqlx::types::Json<Vec<Revision>>) = sqlx::query_as(
            "WITH revisions AS NOT MATERIALIZED (
                 SELECT revision,created_at,author_agent_id FROM public.process_definition_revisions
                 WHERE process_id=$1 AND ($2::integer IS NULL OR revision<$2)
             ), page AS (
                 SELECT * FROM revisions ORDER BY revision DESC LIMIT $3 OFFSET $4
             )
             SELECT (SELECT count(*) FROM revisions),
                    coalesce(jsonb_agg(page ORDER BY revision DESC),'[]'::jsonb) FROM page",
        )
        .bind(self.id)
        .bind(exclude.then_some(self.revision))
        .bind(limit)
        .bind(offset)
        .fetch_one(db)
        .await?;
        Ok(json!({"items": rows.into_iter().map(Revision::metadata).collect::<Vec<_>>(),
            "total": total, "limit": limit, "offset": offset, "has_more": offset < total - limit}))
    }
}

#[derive(Deserialize)]
struct Sources {
    location: String,
    imports: BTreeMap<String, String>,
}

#[derive(FromRow)]
struct Comparison {
    #[sqlx(flatten)]
    metadata: Revision,
    content: String,
    historical: Option<sqlx::types::Json<Sources>>,
    current_revision: i32,
    current_xml: String,
    current: Option<sqlx::types::Json<Sources>>,
}

async fn detail(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path((code, revision)): Path<(String, String)>,
) -> Result<Json<Value>, ApiError> {
    let revision = revision.trim().parse::<i64>().map_err(|_| {
        ApiError::path_validation("revision", "int_parsing", "Input should be a valid integer")
    })?;
    let (mut tx, scope) = definition_store::snapshot(&state, &actor, &headers).await?;
    let definition = Definition::read(&mut tx, &code, &actor, scope).await?;
    let comparison = definition.comparison(&mut tx, revision).await?;
    tx.commit().await?;
    tokio::task::spawn_blocking(move || Json(comparison.response()))
        .await
        .map_err(|_| ApiError::internal())
}

impl Definition {
    async fn comparison(
        &self,
        db: &mut sqlx::PgConnection,
        revision: i64,
    ) -> Result<Comparison, ApiError> {
        sqlx::query_as(
            "SELECT r.revision,r.created_at,r.author_agent_id,r.bpmn_xml AS content,
                    r.bpmn_sources AS historical,d.revision AS current_revision,
                    d.bpmn_xml AS current_xml,c.bpmn_sources AS current
             FROM public.process_definition_revisions r
             JOIN public.process_definitions d ON d.id=r.process_id
             LEFT JOIN public.process_definition_revisions c
                ON c.process_id=d.id AND c.revision=d.revision
             WHERE r.process_id=$1 AND r.revision=$2::bigint",
        )
        .bind(self.id)
        .bind(revision)
        .fetch_optional(db)
        .await?
        .ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, "Process revision not found"))
    }
}

// Python splitlines() ignores the line terminator, including the final one.
// The common comparator retains it, so give each logical line exactly one LF.
fn normalized(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\r' => {
                chars.next_if_eq(&'\n');
                out.push('\n');
            }
            '\x0b' | '\x0c' | '\x1c'..='\x1e' | '\u{85}' | '\u{2028}' | '\u{2029}' => {
                out.push('\n')
            }
            _ => out.push(c),
        }
    }
    if !out.is_empty() && !out.ends_with('\n') {
        out.push('\n');
    }
    out
}

impl Comparison {
    fn response(self) -> Value {
        let (additions, deletions) = crate::app::document::line_changes(
            &normalized(&self.content),
            &normalized(&self.current_xml),
        );
        let mut diff = json!({"revision": self.metadata.revision, "current_revision": self.current_revision,
            "additions": additions, "deletions": deletions});
        let mut detail = self.metadata.metadata();
        detail["content"] = Value::String(self.content);
        if self.historical.is_some() || self.current.is_some() {
            let empty = BTreeMap::new();
            let old = self.historical.as_deref();
            let new = self.current.as_deref();
            let before = old.map_or(&empty, |s| &s.imports);
            let after = new.map_or(&empty, |s| &s.imports);
            diff["import_changes"] = json!({
                "added": after.keys().filter(|k| !before.contains_key(*k)).collect::<Vec<_>>(),
                "removed": before.keys().filter(|k| !after.contains_key(*k)).collect::<Vec<_>>(),
                "modified": before.keys().filter(|k| after.get(*k).is_some_and(|v| v != &before[*k])).collect::<Vec<_>>(),
                "location_changed": old.map(|s| &s.location) != new.map(|s| &s.location)
            });
            if let Some(source) = old {
                detail["location"] = json!(source.location);
                detail["imports"] = json!(source.imports);
            }
        }
        json!({"detail": detail, "diff": diff})
    }
}

#[cfg(test)]
#[path = "tests/definition_history/mod.rs"]
mod tests;
