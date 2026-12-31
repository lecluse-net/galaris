//! Agent-facing Work resources. Bind current authority on each invocation
//! and on delivery of an earlier authenticated observation.
use super::native_read;
use crate::{
    app::{inference::contracts::InferenceError, services::native_capabilities::resource_owners},
    core::util::redact_secrets,
};
use serde_json::{Value, json};
use sqlx::{Postgres, Transaction};
use uuid::Uuid;

type Tx<'a> = Transaction<'a, Postgres>;

fn storage(_: sqlx::Error) -> InferenceError {
    InferenceError::Storage
}

// Requester authority applies even when the Work has no current assignee.
// Delegated access covers owners only, never requests made by a peer.
const VISIBLE: &str = "FROM public.work w WHERE w.deleted_at IS NULL
    AND ($2::int[] IS NULL OR w.agent_id=ANY($2) OR w.requester_agent_id=$1)";

pub(crate) async fn authorize_observation(
    tx: &mut Tx<'_>, agent: i32, ids: &[Uuid],
) -> Result<(), InferenceError> {
    let scope = resource_owners(tx, agent, "work").await?;
    let rows = sqlx::query_scalar::<_, Uuid>(sqlx::AssertSqlSafe(format!(
        "SELECT w.id {VISIBLE} AND w.id=ANY($3) ORDER BY w.id FOR SHARE OF w"
    )))
    .bind(agent).bind(scope).bind(ids)
    .fetch_all(&mut **tx).await.map_err(storage)?;
    (rows.len() == ids.len()).then_some(()).ok_or(InferenceError::Forbidden)
}

pub(crate) async fn fetch(tx: &mut Tx<'_>, agent: i32, id: Uuid) -> Result<Value, InferenceError> {
    let scope = resource_owners(tx, agent, "work").await?;
    let sql = format!(
        "SELECT to_jsonb(snapshot) FROM (SELECT {} {VISIBLE} AND w.id=$3 FOR SHARE OF w) snapshot",
        native_read::PROJECTION
    );
    let mut work: Value = sqlx::query_scalar(sqlx::AssertSqlSafe(sql.as_str()))
        .bind(agent)
        .bind(scope)
        .bind(id)
        .fetch_optional(&mut **tx)
        .await
        .map_err(storage)?
        .ok_or(InferenceError::Forbidden)?;
    super::result_content::hydrate_work(tx, id, &mut work).await.map_err(storage)?;
    snapshot(work)
}

pub(crate) async fn list(
    tx: &mut Tx<'_>,
    agent: i32,
    offset: i64,
    limit: i64,
) -> Result<Vec<Value>, InferenceError> {
    matching(tx, agent, "", offset, limit).await
}

pub(crate) async fn matching(
    tx: &mut Tx<'_>,
    agent: i32,
    query: &str,
    offset: i64,
    limit: i64,
) -> Result<Vec<Value>, InferenceError> {
    let scope = resource_owners(tx, agent, "work").await?;
    let sql = format!(
        "SELECT jsonb_build_object('id',w.id,'revision',coalesce(nullif(w.revision,0),1),
            'label',coalesce(w.label,''),'status',w.status,
            'objective',CASE WHEN $5::text<>'' THEN coalesce(w.objective,'') END,
            'paused',w.paused,'agent_id',w.agent_id,'requester_agent_id',w.requester_agent_id,
            'created_at',w.created_at,'updated_at',w.updated_at,'resource_uri','galaris://work/'||w.id::text)
         {VISIBLE} AND ($5::text='' OR strpos(lower(w.label),lower($5))>0
             OR strpos(lower(w.objective),lower($5))>0 OR strpos(lower(w.feedback),lower($5))>0
             OR strpos(w.id::text,lower($5))>0)
         ORDER BY w.updated_at DESC,w.created_at DESC,w.id DESC
         OFFSET $3 LIMIT $4 FOR SHARE OF w"
    );
    let mut rows: Vec<Value> = sqlx::query_scalar(sqlx::AssertSqlSafe(sql.as_str()))
        .bind(agent)
        .bind(scope)
        .bind(offset.max(0))
        .bind(limit.clamp(1, 501))
        .bind(query.trim())
        .fetch_all(&mut **tx)
        .await
        .map_err(storage)?;
    for item in &mut rows {
        sanitize(item);
    }
    Ok(rows)
}

fn snapshot(row: Value) -> Result<Value, InferenceError> {
    let mut work = native_read::public(row);
    work["resource_uri"] = json!(format!(
        "galaris://work/{}",
        work["id"].as_str().unwrap_or_default()
    ));
    if let Some(data) = work["data"].as_object_mut() {
        // Private scheduler checkpoints and provider state never belong in an
        // agent resource, including those introduced after this projection.
        data.retain(|key, _| !key.starts_with("native_") && !key.starts_with('_'));
    }
    if let Some(messages) = work["messages"].as_array() {
        work["messages"] = super::native_create::normalize_messages(messages)
            .map_err(|_| InferenceError::Storage)?;
    }
    sanitize(&mut work);
    Ok(work)
}

pub(crate) fn sanitize(row: &mut Value) {
    native_read::redact(row);
    fn text(value: &mut Value) {
        match value {
            Value::String(s) => {
                *s = redact_secrets(s).unwrap_or_else(|| "[REDACTED]".into());
            }
            Value::Object(object) => object.values_mut().for_each(text),
            Value::Array(values) => values.iter_mut().for_each(text),
            _ => {}
        }
    }
    text(row);
}

#[cfg(test)]
include!("../tests/work/resources/cases.rs");
