//! Live evidence for a Work analysis case. The caller locks the source and
//! checks Lab edit rights. Follow only currently visible graph edges.
use crate::{
    app::{llm, process},
    core::{
        http::{ApiError, AppState},
        user::Actor,
    },
};
use axum::http::StatusCode;
use chrono::{DateTime, Utc};
use serde_json::{Value, json};
use sqlx::{PgConnection, Postgres, Transaction};
use uuid::Uuid;

mod configuration;
mod signals;
#[cfg(test)]
mod tests;

#[derive(sqlx::FromRow)]
struct Item {
    id: Uuid,
    parent_id: Option<Uuid>,
    source_work_id: Option<Uuid>,
    created_at: DateTime<Utc>,
    payload: Value,
}

async fn graph(
    db: &mut PgConnection,
    work: Uuid,
    owner: Option<i32>,
) -> Result<(Value, Vec<Value>, Vec<Uuid>), ApiError> {
    let mut ids = Vec::new();
    let mut items = Vec::new();
    for ancestors in [true, false] {
        let mut frontier = vec![work];
        while !frontier.is_empty() && ids.len() < 50 {
            let rows = sqlx::query_as::<_, Item>(include_str!("work_analysis/graph.sql"))
                .bind(owner)
                .bind(work)
                .bind(&ids)
                .bind(ancestors)
                .bind(&frontier)
                .bind(50_i64 - ids.len() as i64)
                .fetch_all(&mut *db)
                .await?;
            frontier.clear();
            for item in rows {
                ids.push(item.id);
                if ancestors {
                    frontier.extend([item.parent_id, item.source_work_id].into_iter().flatten());
                } else {
                    frontier.push(item.id);
                }
                items.push(item);
            }
            if items.is_empty() {
                return Err(ApiError::new(StatusCode::NOT_FOUND, "Work not found"));
            }
        }
    }
    let link = |id: Option<Uuid>| {
        json!(
            id.filter(|i| ids.contains(i))
                .map(|i| format!("galaris://work/{i}"))
        )
    };
    for item in &mut items {
        crate::app::work::result_content::hydrate_work(db, item.id, &mut item.payload)
            .await?;
        item.payload["parent_uri"] = link(item.parent_id);
        item.payload["source_work_uri"] = link(item.source_work_id);
    }
    let selected = items.remove(0).payload;
    items.sort_by_key(|row| (row.created_at, row.id));
    Ok((
        selected,
        items.into_iter().map(|row| row.payload).collect(),
        ids,
    ))
}

pub(in crate::app::lab) async fn work_analysis(
    tx: &mut Transaction<'_, Postgres>,
    work: Uuid,
    owner: Option<i32>,
    actor: &Actor,
    state: &AppState,
) -> Result<Value, ApiError> {
    let (selected, related, ids) = graph(tx, work, owner).await?;
    let attempts = sqlx::query_scalar::<_, Value>(
        "SELECT jsonb_build_object(
            'id',id,'work_uri','galaris://work/'||work_id,'attempt_number',attempt_number,
            'phase',phase,'status',status,'started_at',started_at,'finished_at',finished_at,
            'duration',CASE WHEN finished_at IS NOT NULL THEN greatest(0,extract(epoch FROM finished_at-started_at)) END,
            'retryable',retryable,'error',error,'cost',cost,'data',coalesce(data,'{}'))
         FROM public.work_attempts WHERE work_id=ANY($1) ORDER BY started_at,attempt_number,id",
    )
    .bind(&ids)
    .fetch_all(&mut **tx)
    .await?;
    let calls = llm::inspection::work_evidence(tx, owner, &ids)
        .await?
        .into_iter()
        .map(|call| json!(call))
        .collect::<Vec<_>>();
    let runs = process::work_evidence(tx, actor, &ids).await?;
    let mut payload = configuration::read(tx, state, &selected["agent"]).await?;
    payload["deterministic_signals"] =
        signals::collect(work, &selected, &related, &attempts, &calls, &runs);
    payload["evidence_notes"] = json!([
        "The Lab stores only the selected work item identity; this dossier was loaded live from its canonical resource URI.",
        "Current agent capabilities and runtime settings may differ from those at execution time unless the work item trace captured them.",
        "A textual claim is not proof of a tool side effect; use persisted tool calls and process events."
    ]);
    payload["selected_work"] = selected;
    payload["related_work_items"] = Value::Array(related);
    payload["attempts"] = Value::Array(attempts);
    payload["llm_calls"] = Value::Array(calls);
    payload["process_runs"] = Value::Array(runs);
    signals::redact(&mut payload);
    Ok(payload)
}
