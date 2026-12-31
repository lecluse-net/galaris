//! Project and task resources always use the agent's own shares and live Project connection.
pub(crate) use super::observations::Observation;
use super::{Caller, Tx, resource_tasks};
use crate::app::inference::contracts::InferenceError;
use serde_json::Value;

pub(crate) async fn fetch(tx: &mut Tx<'_>, agent: i32, id: i32) -> Result<Value, InferenceError> {
    resource_tasks(tx, Caller::agent(agent, None), Some(id), "", 0, 1)
        .await
        .map_err(|error| {
            if error.status().is_client_error() {
                InferenceError::Forbidden
            } else {
                InferenceError::Storage
            }
        })?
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
    // File Share may request one extra result to decide whether to issue a cursor.
    let limit = limit.max(0);
    if limit == 0 || offset < 0 || offset.checked_add(limit).is_none() {
        return Ok(Vec::new());
    }
    match resource_tasks(
        tx,
        Caller::agent(agent, None),
        None,
        query,
        offset as usize,
        limit as usize,
    )
    .await
    {
        Ok(tasks) => Ok(tasks),
        // A missing Project permission must not suppress other directories.
        Err(error) if error.status().is_client_error() => Ok(Vec::new()),
        Err(_) => Err(InferenceError::Storage),
    }
}

pub(crate) fn task_label(row: &Value) -> String {
    let title = row["title"].as_str().unwrap_or_default();
    match row["project_label"].as_str().filter(|label| !label.is_empty()) {
        Some(label) => format!("{label} · {title}"),
        None => title.to_owned(),
    }
}

async fn projects(
    tx: &mut Tx<'_>, mut caller: Caller, id: Option<i32>, query: &str, offset: i64, limit: i64,
) -> super::Result<Vec<Value>> {
    caller.authorize(tx, if id.is_some() { "get" } else { "list" }, false).await?;
    let rows = sqlx::query_scalar(concat!(
        include_str!("acl.sql"),
        " SELECT jsonb_build_object('id',p.id,'label',p.label,'description',p.description,
            'icon',p.icon,'resource_uri','galaris://project/'||p.id)
          FROM accessible_projects v JOIN projects p USING(id)
          WHERE v.level>0 AND ($4::integer IS NULL OR p.id=$4)
            AND strpos(lower(p.label),lower($5))>0
          ORDER BY lower(p.label),p.id OFFSET $6 LIMIT $7"
    ))
    .bind(caller.user).bind(caller.agent).bind(caller.admin).bind(id).bind(query)
    .bind(offset).bind(limit).fetch_all(&mut **tx).await?;
    if id.is_some() && rows.is_empty() {
        return Err(super::missing());
    }
    Ok(rows)
}

pub(crate) async fn browse_projects(
    tx: &mut Tx<'_>, actor: &crate::core::user::Actor, id: Option<i32>,
    query: &str, offset: usize, limit: usize,
) -> super::Result<Vec<Value>> {
    let caller = Caller { user: Some(actor.user.id), role: actor.role_id, ..Default::default() };
    projects(tx, caller, id, query, offset as i64, limit as i64).await
}

pub(crate) async fn agent_projects(
    tx: &mut Tx<'_>, agent: i32, id: Option<i32>, query: &str, offset: i64, limit: i64,
) -> Result<Vec<Value>, InferenceError> {
    match projects(
        tx,
        Caller::agent(agent, None),
        id,
        query,
        offset,
        limit.max(0),
    )
    .await
    {
        Ok(rows) => Ok(rows),
        Err(error) if error.status().is_client_error() && id.is_none() => Ok(Vec::new()),
        Err(error) if error.status().is_client_error() => Err(InferenceError::Forbidden),
        Err(_) => Err(InferenceError::Storage),
    }
}

#[cfg(test)]
#[path = "tests/resources/mod.rs"]
mod tests;
