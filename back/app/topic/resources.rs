//! Topic metadata exposed to an agent through File Sharing.
//! A Topic account does not grant access to the records attached to it.
use super::read::Topic;
use crate::app::inference::contracts::InferenceError;
use serde_json::Value;
use sqlx::{Postgres, Transaction};
use uuid::Uuid;

type Tx<'a> = Transaction<'a, Postgres>;

/// The console checks the signed-in user and the selected agent separately.
/// Validate the live Topic connection again on every page and every detail.
pub(crate) async fn browse_files(
    tx: &mut Tx<'_>,
    agent: i32,
    id: Option<&str>,
    query: &str,
    offset: usize,
    limit: usize,
) -> Result<Vec<Value>, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT jsonb_build_object('id',t.id,'title',t.title,
                'description',CASE WHEN $2::text IS NOT NULL THEN t.description END,
                'revision',t.revision,'keywords',t.keywords,'memory_item_id',t.memory_item_id,
                'created_at',t.created_at,'updated_at',t.updated_at)
         FROM public.topics t
         WHERE t.deleted_at IS NULL AND ($2::text IS NULL OR t.id=$2::text::uuid)
           AND EXISTS(SELECT FROM public.connections c JOIN public.services s ON s.id=c.service_id
                      WHERE c.agent_id=$1 AND c.active AND s.code='topic')
           AND ($3='' OR strpos(lower(t.title),lower($3))>0 OR strpos(lower(t.description),lower($3))>0)
         ORDER BY t.title,t.id OFFSET $4 LIMIT $5",
    )
    .bind(agent)
    .bind(id)
    .bind(query)
    .bind(offset as i64)
    .bind(limit as i64)
    .fetch_all(&mut **tx)
    .await
}

pub(crate) async fn fetch(tx: &mut Tx<'_>, agent: i32, id: Uuid) -> Result<Value, InferenceError> {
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
    rows(tx, agent, None, query, offset, limit).await
}

pub(crate) async fn authorize_observation(
    tx: &mut Tx<'_>, agent: i32, ids: &[Uuid],
) -> Result<(), InferenceError> {
    let rows = sqlx::query_scalar::<_, Uuid>(concat!(
        include_str!("resource_scope.sql"),
        " SELECT t.id FROM account CROSS JOIN public.topics t
          WHERE t.id=ANY($2) AND t.deleted_at IS NULL ORDER BY t.id FOR SHARE OF t"
    ))
    .bind(agent).bind(ids)
    .fetch_all(&mut **tx).await.map_err(|_| InferenceError::Storage)?;
    (rows.len() == ids.len()).then_some(()).ok_or(InferenceError::Forbidden)
}

async fn rows(
    tx: &mut Tx<'_>,
    agent: i32,
    id: Option<Uuid>,
    query: &str,
    offset: i64,
    limit: i64,
) -> Result<Vec<Value>, InferenceError> {
    // Hold one live account through the caller's transaction. Lack of access
    // produces an empty directory and does not reveal whether a given ID exists.
    let topics = sqlx::query_as::<_, Topic>(concat!(
        include_str!("resource_scope.sql"), "
         SELECT t.id,t.revision,t.title,t.description,t.keywords,t.memory_item_id,t.created_at,t.updated_at
         FROM account CROSS JOIN public.topics t
         WHERE t.deleted_at IS NULL AND ($2::uuid IS NULL OR t.id=$2)
           AND ($3::text='' OR strpos(lower(t.title),lower($3))>0
                OR strpos(lower(t.description),lower($3))>0)
         ORDER BY t.title,t.id OFFSET $4 LIMIT $5 FOR SHARE OF t",
    ))
    .bind(agent)
    .bind(id)
    .bind(query)
    .bind(offset.max(0))
    .bind(limit.max(0))
    .fetch_all(&mut **tx)
    .await
    .map_err(|_| InferenceError::Storage)?;
    topics
        .into_iter()
        .map(|topic| serde_json::to_value(topic).map_err(|_| InferenceError::Storage))
        .collect()
}

#[cfg(test)]
#[path = "tests/resources/mod.rs"]
mod tests;
