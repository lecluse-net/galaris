//! Timing-only projection for a previously admitted Conversation supervisor.

use galaris_database::{Error, PgConnection, Row, query, query_scalar};
use serde_json::Value;

use crate::activity_timing_read as timing;

pub struct Projection {
    pub execution: Value,
    pub tasks: Vec<Value>,
}

pub async fn read(
    db: &mut PgConnection,
    round_id: &str,
    agent_id: i32,
) -> Result<Projection, Error> {
    let rows = query(
        "SELECT t.id::text, t.label, (t.data->'_startup_timing')::text AS admission,
                (a.data->'claimed_at')::text AS claimed, t.lifecycle_timing::text AS lifecycle
         FROM public.tasks t
         LEFT JOIN public.task_attempts a ON a.task_id=t.id AND a.attempt_number=1
         WHERE t.deleted_at IS NULL AND t.agent_id=$2 AND EXISTS (
             SELECT FROM public.conversation_task_links link
             WHERE link.round_id=$1::text::uuid AND link.task_id=t.id
         ) ORDER BY t.created_at,t.id",
    )
    .bind(round_id)
    .bind(agent_id)
    .fetch_all(&mut *db)
    .await?;
    let mut tasks = Vec::with_capacity(rows.len());
    if !rows.is_empty() {
        let ids = rows
            .iter()
            .map(|row| row.try_get::<String, _>("id"))
            .collect::<Result<Vec<_>, _>>()?;
        let instant: String = query_scalar(
            "SELECT to_char(clock_timestamp() AT TIME ZONE 'UTC','YYYY-MM-DD\"T\"HH24:MI:SS.US\"Z\"')",
        ).fetch_one(&mut *db).await?;
        let now = instant
            .parse()
            .map_err(|_| Error::Protocol("invalid observation time".into()))?;
        let mut calls = timing::intervals(db, &ids).await?;
        for (row, id) in rows.into_iter().zip(ids) {
            tasks.push(timing::project(
                &id,
                row.try_get("label")?,
                &decode(row.try_get("admission")?)?,
                &decode(row.try_get("claimed")?)?,
                &decode(row.try_get("lifecycle")?)?,
                &calls.remove(&id).unwrap_or_default(),
                now,
            ));
        }
    }
    let execution = timing::round_execution(db, round_id, agent_id).await?;
    Ok(Projection { execution, tasks })
}

fn decode(value: Option<&str>) -> Result<Value, Error> {
    value.map_or(Ok(Value::Null), |raw| {
        serde_json::from_str(raw).map_err(|error| Error::Decode(Box::new(error)))
    })
}
