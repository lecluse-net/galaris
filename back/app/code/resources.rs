//! Metadata for registered checkouts. File Sharing admits the operation and
//! Code rechecks the exact agent grant without opening a Console or editor.
use super::repositories;
use crate::app::inference::contracts::InferenceError;
use serde_json::{Value, json};
use sqlx::{Postgres, Transaction};
use uuid::Uuid;

type Tx<'a> = Transaction<'a, Postgres>;

#[derive(sqlx::FromRow)]
struct Checkout {
    id: Uuid,
    label: String,
    branch: Option<String>,
    head: Option<String>,
}

impl Checkout {
    fn metadata(self) -> Value {
        json!({
            "id": self.id,
            "label": self.label,
            "branch": self.branch,
            "head": self.head,
            "uri": format!("galaris://code/{}", self.id),
            "description": "Current shared Git checkout; this reference is not a historical snapshot."
        })
    }
}

// Both projections search the stored name, with literal wildcards and stable
// pagination. Only the MCP projection needs the path and execution locks.
const GRANTED: &str = "FROM public.code_workspaces w
    JOIN public.code_grants g ON g.workspace_id=w.id AND g.agent_id=$1";
const PAGE: &str = "WHERE ($2::uuid IS NULL OR w.id=$2) AND g.mode IN ('read','edit')
    AND ($3='' OR strpos(lower(w.label),lower($3))>0)
    ORDER BY w.created_at DESC,w.id OFFSET $4 LIMIT $5";

/// The human File Sharing browser displays the stored name. Never fetch
/// checkout paths, credentials or state from the remote Console for it.
pub(crate) async fn directory(
    tx: &mut Tx<'_>,
    agent: i32,
    id: Option<Uuid>,
    query: &str,
    offset: i64,
    limit: i64,
) -> Result<Vec<Value>, sqlx::Error> {
    let rows = sqlx::query_as::<_, Checkout>(sqlx::AssertSqlSafe(format!(
        "SELECT w.id,w.label,w.branch,w.head {GRANTED} {PAGE}"
    )))
    .bind(agent)
    .bind(id)
    .bind(query)
    .bind(offset)
    .bind(limit)
    .fetch_all(&mut **tx)
    .await?;
    Ok(rows.into_iter().map(Checkout::metadata).collect())
}

pub(crate) async fn authorize_observation(
    tx: &mut Tx<'_>, agent: i32, ids: &[Uuid],
) -> Result<(), InferenceError> {
    let rows = sqlx::query_scalar::<_, Uuid>(sqlx::AssertSqlSafe(format!(
        "SELECT w.id {GRANTED}
         JOIN public.agents a ON a.id=g.agent_id AND a.deleted_at IS NULL
         JOIN public.users u ON u.id=a.user_id AND u.is_active AND NOT u.invitation_pending
         WHERE w.id=ANY($2) AND g.mode IN ('read','edit')
         ORDER BY w.id FOR SHARE OF g,w,a,u"
    )))
    .bind(agent).bind(ids)
    .fetch_all(&mut **tx).await.map_err(|_| InferenceError::Storage)?;
    (rows.len() == ids.len()).then_some(()).ok_or(InferenceError::Forbidden)
}

async fn visible(
    tx: &mut Tx<'_>,
    agent: i32,
    id: Option<Uuid>,
    query: &str,
    offset: i64,
    limit: i64,
) -> Result<Vec<Value>, InferenceError> {
    #[derive(sqlx::FromRow)]
    struct AgentCheckout {
        id: Uuid,
        root: String,
        home: String,
        branch: Option<String>,
        head: Option<String>,
    }
    sqlx::query_as::<_, AgentCheckout>(sqlx::AssertSqlSafe(format!(
        "SELECT w.id,w.home,w.root,w.branch,w.head {GRANTED}
         JOIN public.agents a ON a.id=g.agent_id AND a.deleted_at IS NULL
         JOIN public.users u ON u.id=a.user_id AND u.is_active AND NOT u.invitation_pending
         {PAGE} FOR SHARE OF g,w,a,u"
    )))
    .bind(agent)
    .bind(id)
    .bind(query)
    .bind(offset.max(0))
    .bind(limit.max(1))
    .fetch_all(&mut **tx)
    .await
    .map_err(|_| InferenceError::Storage)?
    .into_iter()
    .map(|row| {
        let label = repositories::label(&row.home, &row.root)
            .filter(|path| !path.split('/').any(|part| part == ".."))
            .ok_or(InferenceError::Forbidden)?;
        Ok(Checkout { id: row.id, label, branch: row.branch, head: row.head }.metadata())
    })
    .collect()
}

pub(crate) async fn fetch(
    tx: &mut Tx<'_>,
    agent: i32,
    id: Uuid,
) -> Result<Value, InferenceError> {
    visible(tx, agent, Some(id), "", 0, 1)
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
    visible(tx, agent, None, query, offset, limit).await
}

#[cfg(test)]
#[path = "tests/resources/mod.rs"]
mod tests;
