//! The minimal read contract for processes launched by a scheduler.

use std::collections::BTreeMap;

use sqlx::{FromRow, PgConnection};
use uuid::Uuid;

#[derive(FromRow)]
pub(crate) struct Status {
    pub(crate) id: Uuid,
    pub(crate) engine: String,
    state: String,
}

impl Status {
    pub(crate) fn execution_state(&self) -> &'static str {
        match self.state.as_str() {
            "success" => "done",
            "cancelled" => "cancelled",
            "error" => "error",
            "running" => "running",
            "waiting" => "waiting",
            "paused" => "paused",
            "queued" => "queued",
            _ => "unavailable",
        }
    }
}

pub(crate) async fn inspect(
    db: &mut PgConnection,
    agent: i32,
    ids: &[Uuid],
) -> Result<BTreeMap<Uuid, Status>, sqlx::Error> {
    if ids.is_empty() {
        return Ok(BTreeMap::new());
    }
    let rows = sqlx::query_as::<_, Status>(
        "SELECT id,engine_code AS engine,status AS state FROM public.process_runs
         WHERE id=ANY($1) AND launcher_agent_id=$2 AND deleted_at IS NULL",
    )
    .bind(ids)
    .bind(agent)
    .fetch_all(db)
    .await?;
    Ok(rows.into_iter().map(|row| (row.id, row)).collect())
}
