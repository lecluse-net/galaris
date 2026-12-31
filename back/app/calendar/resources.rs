//! Credential-free metadata for galaris://calendar/<feed>. The console and
//! agent directory supply their own current delegation, never a cached ACL.
use crate::app::{
    inference::contracts::InferenceError, services::native_capabilities::resource_owners,
};
use chrono::{DateTime, Utc};
use serde::Serialize;
use serde_json::Value;
use sqlx::{FromRow, PgConnection, Postgres, Transaction};

type Tx<'a> = Transaction<'a, Postgres>;

#[derive(Serialize, FromRow)]
pub(super) struct Resource {
    id: i32,
    uri: String,
    agent_id: Option<i32>,
    label: String,
    owner_label: Option<String>,
    source_kind: String,
    timezone: String,
    active: bool,
    writable: bool,
    created_at: DateTime<Utc>,
    updated_at: Option<DateTime<Utc>>,
}

const DIRECTORY: &str = "SELECT f.id, 'galaris://calendar/' || f.id AS uri, c.agent_id,
        f.label, f.owner_label, f.source_kind, f.timezone, f.active, f.writable, f.created_at, f.updated_at
    FROM public.calendar_feeds f
    JOIN public.connections c ON c.id=f.connection_id AND c.active";

pub(super) async fn managed(
    db: &mut PgConnection,
    user: i32,
    global: bool,
    query: &str,
    skip: i64,
    limit: i64,
) -> Result<Vec<Resource>, sqlx::Error> {
    sqlx::query_as(sqlx::AssertSqlSafe(format!("{DIRECTORY}
        LEFT JOIN public.agents a ON a.id=c.agent_id AND a.deleted_at IS NULL
        WHERE f.deleted_at IS NULL AND (c.user_id=$1 OR (a.id IS NOT NULL AND (a.user_id=$1 OR $2)))
        AND ($3::text='' OR strpos(lower(f.label),lower($3))>0
             OR strpos(lower(f.owner_label),lower($3))>0)
        ORDER BY f.label,f.id OFFSET $4 LIMIT $5")))
        .bind(user).bind(global).bind(query).bind(skip).bind(limit).fetch_all(db).await
}

pub(crate) async fn fetch(tx: &mut Tx<'_>, agent: i32, id: i32) -> Result<Value, InferenceError> {
    rows(tx, agent, Some(id), "", 0, 1)
        .await?
        .pop()
        .ok_or(InferenceError::Forbidden)
}

pub(crate) async fn matching(
    tx: &mut Tx<'_>,
    agent: i32,
    query: &str,
    offset: i64,
    limit: i64,
) -> Result<Vec<Value>, InferenceError> {
    rows(
        tx,
        agent,
        None,
        query.trim(),
        offset.max(0),
        limit.max(1),
    )
    .await
}

pub(crate) async fn browse_files(
    tx: &mut Tx<'_>,
    scope: Option<&[i32]>,
    id: Option<&str>,
    query: &str,
    offset: usize,
    limit: usize,
) -> Result<Vec<Value>, sqlx::Error> {
    let id = match id {
        Some(locator) => match locator.parse::<i32>() {
            Ok(id) if id.to_string() == locator => Some(id),
            _ => return Ok(Vec::new()),
        },
        None => None,
    };
    scoped(tx, scope, id, query, offset as i64, limit as i64).await
}

async fn rows(
    tx: &mut Tx<'_>,
    agent: i32,
    id: Option<i32>,
    query: &str,
    offset: i64,
    limit: i64,
) -> Result<Vec<Value>, InferenceError> {
    // Resolve delegation from Calendar, even for feeds from another provider.
    // Feed activity is descriptive; disabling the underlying account revokes access.
    let scope = resource_owners(tx, agent, "calendar").await?;
    scoped(tx, scope.as_deref(), id, query, offset, limit)
        .await
        .map_err(|_| InferenceError::Storage)
}

pub(crate) async fn authorize_observation(
    tx: &mut Tx<'_>, agent: i32, ids: &[i32],
) -> Result<(), InferenceError> {
    let scope = resource_owners(tx, agent, "calendar").await?;
    let rows = sqlx::query_scalar::<_, i32>(
        "SELECT f.id FROM public.calendar_feeds f
         JOIN public.connections c ON c.id=f.connection_id AND c.active
         JOIN public.agents a ON a.id=c.agent_id AND a.deleted_at IS NULL
         WHERE f.deleted_at IS NULL AND ($1::int[] IS NULL OR c.agent_id=ANY($1))
           AND f.id=ANY($2) ORDER BY f.id FOR SHARE OF f,c,a"
    )
    .bind(scope).bind(ids)
    .fetch_all(&mut **tx).await.map_err(|_| InferenceError::Storage)?;
    (rows.len() == ids.len()).then_some(()).ok_or(InferenceError::Forbidden)
}

async fn scoped(
    tx: &mut Tx<'_>,
    scope: Option<&[i32]>,
    id: Option<i32>,
    query: &str,
    offset: i64,
    limit: i64,
) -> Result<Vec<Value>, sqlx::Error> {
    sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        "SELECT to_jsonb(resource) FROM ({DIRECTORY}
           JOIN public.agents a ON a.id=c.agent_id AND a.deleted_at IS NULL
           WHERE f.deleted_at IS NULL
           AND ($1::int[] IS NULL OR c.agent_id=ANY($1))
           AND ($2::int IS NULL OR f.id=$2)
           AND ($3::text='' OR strpos(lower(f.label),lower($3))>0
                OR strpos(lower(f.owner_label),lower($3))>0)
         ORDER BY f.label,f.id OFFSET $4 LIMIT $5 FOR SHARE OF f,c,a) resource
         ORDER BY resource.label,resource.id"
    )))
    .bind(scope)
    .bind(id)
    .bind(query)
    .bind(offset)
    .bind(limit)
    .fetch_all(&mut **tx)
    .await
}

#[cfg(test)]
#[path = "tests/resources/mod.rs"]
mod tests;
